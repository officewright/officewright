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
        // So is one that holds an absolute position tab.
        paragraph("Hidden with a tab", true, true, "").replace(
            "</w:t></w:r>",
            r#"</w:t><w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"/></w:r>"#,
        ),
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

/// The message of a paragraph mark deleted as a tracked change.
const DELETED_MARK: &str = "a paragraph mark deleted or moved away as a tracked change (w:del or w:moveFrom) is kept, so the paragraph is not joined to the next as in Word's PDF of the document without markup, here and wherever else the document has one";

/// The entries of the translation of a document with this body.
fn entries(body: &str) -> Vec<String> {
    translate(&super::open(body))
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn keeps_a_hidden_paragraph_that_lists_what_it_leaves_out() {
    // From the review of #672: what the translation leaves out has no inline that shows
    // whether Word hides it, so a paragraph that lists something is kept with its entries:
    // a text frame, an equation, a date placeholder.
    let frame = r#"<w:framePr w:w="2000" w:hAnchor="page"/>"#;
    let hidden_mark = |content: &str| {
        format!(
            r#"<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr><w:r><w:rPr><w:vanish/></w:rPr><w:t>{content}</w:t></w:r></w:p>"#
        )
    };
    let body = [
        paragraph("Hidden framed", true, true, frame),
        hidden_mark("Hidden equation").replace(
            "</w:p>",
            r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"/></w:p>"#,
        ),
        hidden_mark("Hidden date").replace(
            "</w:t></w:r>",
            r#"</w:t><w:dayShort/></w:r>"#,
        ),
        // The placeholder in a shown run of its own.
        hidden_mark("Shown date").replace(
            "</w:p>",
            r#"<w:r><w:dayShort/></w:r></w:p>"#,
        ),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    let translation = translate(&super::open(&body));
    assert_eq!(
        texts(translation.document().sections()[0].blocks()),
        [
            "Hidden framed",
            "Hidden equation",
            "Hidden date",
            "Shown date",
            "Plain"
        ]
    );
    let entries: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(entries.len(), 4, "{entries:?}");
    for (entry, (at, what)) in entries.iter().zip([
        ("sections[0].blocks[0]", "a text frame"),
        ("sections[0].blocks[1].inlines", "an equation is left out"),
        (
            "sections[0].blocks[2].inlines",
            "an element in a run is left out (w:dayShort)",
        ),
        (
            "sections[0].blocks[3].inlines",
            "an element in a run is left out (w:dayShort)",
        ),
    ]) {
        assert!(
            entry.starts_with(&format!("{at}: ")) && entry.contains(what),
            "{entries:?}"
        );
    }
}

#[test]
fn leaves_out_a_paragraph_hidden_whole_and_keeps_what_others_list() {
    // From the review of #672: what is listed after a paragraph left out, before the next
    // block, stays listed, at the place the paragraph would have had.
    let chunk = [
        paragraph("Hidden", true, true, ""),
        r#"<w:altChunk r:id="rId9"/>"#.to_owned(),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    assert_eq!(
        entries(&chunk),
        ["sections[0].blocks[0]: a block-level w:altChunk is left out"]
    );
    // So is what the table that follows one lists.
    let table = [
        paragraph("Hidden", true, true, ""),
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcFitText/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#.to_owned(),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    assert_eq!(
        texts(translate(&super::open(&table)).document().sections()[0].blocks()),
        ["", "Plain"]
    );
    let listed = entries(&table);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(
        listed[0].starts_with("sections[0].blocks[0]") && listed[0].contains("text fitting"),
        "{listed:?}"
    );
    // The mark before one, deleted as a tracked change, is listed, and the paragraph is
    // still left out.
    let deleted = |properties: &str, hidden: bool| {
        let vanish = if hidden { "<w:vanish/>" } else { "" };
        format!(
            r#"<w:p><w:pPr><w:rPr>{vanish}<w:del w:id="1" w:author="a" w:date="2026-01-01T00:00:00Z"/></w:rPr>{properties}</w:pPr><w:r><w:rPr>{vanish}</w:rPr><w:t>Mark deleted</w:t></w:r></w:p>"#
        )
    };
    let before = [
        deleted("", false),
        paragraph("Hidden", true, true, ""),
        paragraph("Plain", false, false, ""),
    ]
    .concat();
    let translation = translate(&super::open(&before));
    assert_eq!(
        texts(translation.document().sections()[0].blocks()),
        ["Mark deleted", "Plain"]
    );
    assert_eq!(
        entries(&before),
        [format!("sections[0].blocks[0]: {DELETED_MARK}")]
    );
    // Its own mark deleted too, it is left out, joined to nothing.
    let own = [deleted("", true), paragraph("Plain", false, false, "")].concat();
    let translation = translate(&super::open(&own));
    assert_eq!(
        texts(translation.document().sections()[0].blocks()),
        ["Plain"]
    );
    assert!(entries(&own).is_empty());
    // The last of its blocks, it is kept with its deleted mark, which the next section
    // lists.
    let last = [deleted("<w:sectPr/>", true), "<w:p/>".to_owned()].concat();
    assert_eq!(
        entries(&last),
        [format!("sections[0].blocks[0]: {DELETED_MARK}")]
    );
}

#[test]
fn leaves_out_a_paragraph_of_hidden_text_tabs_breaks_symbols_hyphens_and_fields() {
    // A paragraph hidden whole may hold anything that stands in a line of text, and
    // fields whose results do.
    let run = |hidden: bool, content: &str| {
        let vanish = if hidden {
            "<w:rPr><w:vanish/></w:rPr>"
        } else {
            ""
        };
        format!("<w:r>{vanish}{content}</w:r>")
    };
    let field = |begin: bool, result: &str| {
        [
            run(begin, r#"<w:fldChar w:fldCharType="begin"/>"#),
            run(true, "<w:instrText> PAGE </w:instrText>"),
            run(true, r#"<w:fldChar w:fldCharType="separate"/>"#),
            result.to_owned(),
            run(true, r#"<w:fldChar w:fldCharType="end"/>"#),
        ]
        .concat()
    };
    let contents = [
        "<w:t>Text</w:t>",
        "<w:tab/>",
        "<w:br/>",
        r#"<w:sym w:font="Symbol" w:char="F061"/>"#,
        "<w:softHyphen/>",
        "<w:noBreakHyphen/>",
    ];
    let hidden_paragraph =
        |runs: &str| format!(r#"<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr>{runs}</w:p>"#);
    let all_hidden: String = contents.iter().map(|content| run(true, content)).collect();
    let hidden_result = field(
        true,
        &[run(true, "<w:t>1</w:t>"), run(true, "<w:tab/>")].concat(),
    );
    let mut body = vec![
        hidden_paragraph(&all_hidden),
        hidden_paragraph(&hidden_result),
    ];
    // Any of them shown keeps the paragraph, with the text "Kept".
    for shown in contents {
        let runs: String = contents
            .iter()
            .map(|content| run(*content != shown, content))
            .collect();
        body.push(hidden_paragraph(&format!(
            "{}{runs}",
            run(true, "<w:t>Kept</w:t>")
        )));
    }
    // A field with a result shown, or begun in a shown run with no result: it takes the
    // style of its result's first inline, else that of its beginning, and the layout shows
    // the page number in its place.
    body.push(hidden_paragraph(&format!(
        "{}{}",
        run(true, "<w:t>Kept</w:t>"),
        field(false, "")
    )));
    for shown in contents {
        body.push(hidden_paragraph(&format!(
            "{}{}",
            run(true, "<w:t>Kept</w:t>"),
            // The result's first inline hidden, which gives the field its style.
            field(
                true,
                &[run(true, "<w:t>1</w:t>"), run(false, shown)].concat()
            )
        )));
    }
    body.push(paragraph("End", false, false, ""));
    let translation = translate(&super::open(&body.concat()));
    let blocks = translation.document().sections()[0].blocks();
    let kept: Vec<String> = texts(blocks)
        .into_iter()
        .filter(|text| text.starts_with("Kept"))
        .collect();
    assert_eq!(kept.len(), 2 * contents.len() + 1, "{:?}", texts(blocks));
    assert_eq!(blocks.len(), kept.len() + 1, "{:?}", texts(blocks));
}

#[test]
fn keeps_the_entry_of_a_hidden_chart_in_the_line() {
    // From the review of #738: Word keeps the room of a hidden shape in the line and draws
    // nothing of it; what it does with a hidden chart is not shown, so the chart is left
    // out and listed, as one not hidden is, and gets no room.
    let body = r#"<w:p><w:r><w:t>Before </w:t></w:r><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="457200"/><wp:docPr id="1" name="c" hidden="1"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let translation = translate(&super::open(body));
    let ir::Block::Paragraph(paragraph) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a paragraph");
    };
    assert!(
        !paragraph
            .inlines()
            .iter()
            .any(|inline| matches!(inline, ir::Inline::Object(_))),
        "{:?}",
        paragraph.inlines()
    );
    let listed: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        listed
            .iter()
            .any(|entry| entry.contains("a drawing that shows no picture")),
        "{listed:?}"
    );
}

#[test]
fn renders_a_hidden_shape_in_the_line_of_a_text_box() {
    // From the re-check of #738: the room of a hidden shape in the line is an unpainted
    // shape, which a text box may hold; an empty text box there failed the rendering. A
    // hidden text box in it, which the model does not read, keeps its entry.
    let wps = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
    let drawing = |id: u32, size: &str, hidden: &str, content: &str| {
        format!(
            r#"<w:r><w:drawing><wp:inline><wp:extent {size}/><wp:docPr id="{id}" name="d"{hidden}/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="{wps}"><wps:wsp xmlns:wps="{wps}">{content}<wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
        )
    };
    let small = r#"cx="457200" cy="228600""#;
    let hidden = r#" hidden="1""#;
    let inner = [
        drawing(2, small, hidden, "<wps:spPr/>"),
        drawing(
            3,
            small,
            hidden,
            "<wps:spPr/><wps:txbx><w:txbxContent><w:p/></w:txbxContent></wps:txbx>",
        ),
        // A linked one too (from the re-check of #738).
        drawing(
            4,
            small,
            hidden,
            r#"<wps:spPr/><wps:linkedTxbx id="1" seq="1"/>"#,
        ),
    ]
    .concat();
    let outer = drawing(
        1,
        r#"cx="1828800" cy="914400""#,
        "",
        &format!(
            "<wps:spPr/><wps:txbx><w:txbxContent><w:p>{inner}</w:p></w:txbxContent></wps:txbx>"
        ),
    );
    let document = super::open(&format!("<w:p>{outer}</w:p>"));
    let (_, report) = document
        .save_pdf_bytes(&officewright_layout::RenderOptions::new().with_system_fonts(false))
        .unwrap();
    let listed: Vec<String> = report.iter().map(ToString::to_string).collect();
    assert_eq!(
        listed
            .iter()
            .filter(|entry| entry.contains("a drawing that shows no picture"))
            .count(),
        2,
        "{listed:?}"
    );
}

#[test]
fn keeps_the_room_of_a_hidden_text_box_s_line_only_when_the_line_shows() {
    // From the re-check of #738: a hidden text box keeps its line's room in its insets
    // though the line is not drawn; a line that is fully transparent takes none.
    let wps = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
    let insets = |alpha: &str| {
        let body = format!(
            r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="457200"/><wp:docPr id="1" name="b" hidden="1"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="{wps}"><wps:wsp xmlns:wps="{wps}"><wps:cNvSpPr txBox="1"/><wps:spPr><a:ln w="12700"><a:solidFill><a:srgbClr val="000000">{alpha}</a:srgbClr></a:solidFill></a:ln></wps:spPr><wps:txbx><w:txbxContent><w:p/></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        );
        let translation = translate(&super::open(&body));
        let ir::Block::Paragraph(paragraph) = &translation.document().sections()[0].blocks()[0]
        else {
            panic!("a paragraph");
        };
        let Some(ir::Inline::Object(object)) = paragraph.inlines().first() else {
            panic!("the box: {:?}", paragraph.inlines());
        };
        let ir::ObjectContent::TextBox(text_box) = object.content() else {
            panic!("a text box");
        };
        text_box.insets().left().0
    };
    // A 1 pt line: half of it inside the frame, on top of the default 7.2 pt.
    assert!((insets("") - 7.7).abs() < 1e-9, "{}", insets(""));
    assert!((insets(r#"<a:alpha val="0"/>"#) - 7.2).abs() < 1e-9);
}
