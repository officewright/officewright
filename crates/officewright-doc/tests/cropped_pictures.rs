//! What the PDF holds of cropped pictures, compared with Word's PDF of
//! `word-rules/E-vml-crop-rotate.docx`. It reads `tests/corpus` at the root of the
//! repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Document, RenderOptions};

#[test]
fn a_pdf_holds_only_the_pixels_that_crops_leave_as_word_s_does() {
    // #827: `pdfimages -list` of Word's PDF gives the image of 200 by 100 pixels as 200x100
    // where it is not cropped (cases 01 and 07, whose crop adds room), 180x100 with a tenth
    // off the left (02 and 03, one image here) or the right (05), and 200x90 with a tenth
    // off the top (04) or the bottom (06).
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let document =
        Document::open(root.join("tests/corpus/word-rules/E-vml-crop-rotate.docx")).unwrap();
    let options = RenderOptions::new()
        .with_system_fonts(false)
        .with_font_dir(root.join("tests/fonts"));
    let (pdf, _) = document.save_pdf_bytes(&options).unwrap();
    let text = String::from_utf8_lossy(&pdf);
    let mut sizes: Vec<&str> = text
        .split("/Subtype /Image ")
        .skip(1)
        .map(|image| {
            let end = image.find(" /ColorSpace").unwrap();
            &image[..end]
        })
        .collect();
    sizes.sort_unstable();
    assert_eq!(
        sizes,
        [
            "/Width 180 /Height 100",
            "/Width 180 /Height 100",
            "/Width 200 /Height 100",
            "/Width 200 /Height 90",
            "/Width 200 /Height 90",
        ]
    );
}
