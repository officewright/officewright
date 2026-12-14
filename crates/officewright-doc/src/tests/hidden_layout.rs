//! Hidden runs in the translation into the layout IR: their objects, which Word does not
//! draw, are left out as their text is.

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
