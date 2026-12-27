//! Indents in character units and spacing in line units, as Word's renders of the
//! `word-rules/E-paragraph-units*.docx` documents place them. It reads `tests/corpus` at the root of the
//! repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_core::Pt;
use officewright_doc::Document;
use officewright_layout::ir;

#[test]
fn converts_character_and_line_units_as_words_render_shows() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules/E-paragraph-units.docx");
    let document = Document::open(path).unwrap();
    let translation = document.to_layout_ir();
    let props: Vec<&ir::ParagraphProps> = translation.document().sections()[0]
        .blocks()
        .iter()
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => Some(paragraph.props()),
            _ => None,
        })
        .collect();
    // From the reference's geometry.json: each case's line starts at the 72 pt margin
    // plus its indent (93.98, 93.98, 144.02 and 105.02 pt), and the space before a case
    // is the distance from the line before less the line pitch of 13.46 pt (11.86, 11.98,
    // 23.98 and 5.98 pt). The text is 11 pt.
    let indents: Vec<Pt> = props[..4].iter().map(|p| p.indent().start()).collect();
    // 1: a style's 2 characters; 2: the same over a later 72 pt; 3: characters 0 cancel
    // them, so the 72 pt counts; 4: 3 characters over 50 pt at one level.
    assert_eq!(indents, [Pt(22.0), Pt(22.0), Pt(72.0), Pt(33.0)]);
    let before: Vec<Pt> = props[4..8].iter().map(|p| p.spacing().before()).collect();
    // 5: a style's line; 6: the same over a later 24 pt; 7: lines 0 cancel it; 8: half a
    // line over 24 pt at one level.
    assert_eq!(before, [Pt(12.0), Pt(12.0), Pt(24.0), Pt(6.0)]);
    // Nothing about the units is listed.
    assert!(
        translation
            .left_out()
            .iter()
            .all(|entry| !entry.message().contains("units")),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn measures_characters_in_normal_s_font_size_as_word_does() {
    // #696: word-rules/E-paragraph-units-normal.docx: Normal is 16 pt over defaults of
    // 11 pt, and each paragraph of cases 01 to 05 has w:leftChars 200. Word's lines start
    // at 104.1 pt in all five, 32 pt past the 72 pt margin: 2 × Normal's 16 pt, whatever
    // the mark's and the text's size (11 or 20 pt, Latin or East Asian, w:sz or w:szCs).
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules/E-paragraph-units-normal.docx");
    let document = Document::open(path).unwrap();
    let translation = document.to_layout_ir();
    let indents: Vec<Pt> = translation.document().sections()[0]
        .blocks()
        .iter()
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => Some(paragraph.props().indent().start()),
            _ => None,
        })
        .filter(|indent| *indent != Pt(0.0))
        .collect();
    assert_eq!(indents.len(), 5, "{indents:?}");
    assert!(
        indents.iter().all(|indent| *indent == Pt(32.0)),
        "{indents:?}"
    );
}

/// The indents of the first section's paragraphs, of a rule document of `tests/corpus`;
/// none when it does not open or has no section.
fn indents(document: &str) -> Option<Vec<ir::Indent>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules")
        .join(document);
    let document = Document::open(path).ok()?;
    let translation = document.to_layout_ir();
    let section = translation.document().sections().first()?;
    Some(
        section
            .blocks()
            .iter()
            .filter_map(|block| match block {
                ir::Block::Paragraph(paragraph) => Some(paragraph.props().indent()),
                _ => None,
            })
            .collect(),
    )
}

#[test]
fn starts_the_lines_of_a_hanging_indent_in_characters_where_word_does() {
    // word-rules/E-paragraph-units-sizes.docx, cases 01 to 04: w:leftChars 300 and
    // w:hangingChars 100, with Normal 11 pt and styles, marks and text of 10 to 14 pt. Word
    // starts every first line 33 pt past the margin, 3 × Normal's 11 pt, and the other lines
    // as far past it as the text's size: 43, 43, 47 and 47 pt (#761).
    let lines: Vec<(Pt, Pt)> = indents("E-paragraph-units-sizes.docx")
        .unwrap()
        .into_iter()
        .filter(|indent| indent.first_line() < Pt(0.0))
        .map(|indent| (Pt(indent.start().0 + indent.first_line().0), indent.start()))
        .collect();
    assert_eq!(
        lines,
        [
            (Pt(33.0), Pt(43.0)),
            (Pt(33.0), Pt(43.0)),
            (Pt(33.0), Pt(47.0)),
            (Pt(33.0), Pt(47.0)),
        ]
    );
}

#[test]
fn measures_characters_on_a_grid_of_characters_as_word_does() {
    // word-rules/E-paragraph-units-char-grid.docx: a grid of lines and characters with
    // w:charSpace 40960, a character of 11 + 10 pt. Word's formatting gives case 01
    // (w:leftChars 200 beside 72 pt) a start of 42 pt; case 02 (w:hangingChars 100 beside
    // 72 pt and a hanging of 18 pt) 21 pt and a first line of -21 pt; case 03 (72 pt only)
    // 72 pt (#761).
    let cases: Vec<(Pt, Pt)> = indents("E-paragraph-units-char-grid.docx")
        .unwrap()
        .into_iter()
        .filter(|indent| *indent != ir::Indent::default())
        .map(|indent| (indent.start(), indent.first_line()))
        .collect();
    assert_eq!(
        cases,
        [
            (Pt(42.0), Pt(0.0)),
            (Pt(21.0), Pt(-21.0)),
            (Pt(72.0), Pt(0.0)),
        ]
    );
}

#[test]
fn measures_lines_on_a_grid_of_lines_as_word_does() {
    // word-rules/E-paragraph-units-line-grid.docx: a grid of lines of 24 pt. Word's
    // formatting gives w:beforeLines 100 beside 6 pt 24 pt of space before, 50 12 pt, 6 pt
    // alone 6 pt, and w:afterLines 100 beside 6 pt 24 pt after (#761).
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules/E-paragraph-units-line-grid.docx");
    let document = Document::open(path).unwrap();
    let translation = document.to_layout_ir();
    let spacing: Vec<(Pt, Pt)> = translation.document().sections()[0]
        .blocks()
        .iter()
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => {
                let spacing = paragraph.props().spacing();
                Some((spacing.before(), spacing.after()))
            }
            _ => None,
        })
        .filter(|&(before, after)| before != Pt(0.0) || after != Pt(0.0))
        .collect();
    assert_eq!(
        spacing,
        [
            (Pt(24.0), Pt(0.0)),
            (Pt(12.0), Pt(0.0)),
            (Pt(6.0), Pt(0.0)),
            (Pt(0.0), Pt(24.0)),
        ]
    );
}

#[test]
fn measures_lines_on_every_kind_of_grid_as_word_does() {
    // word-rules/E-paragraph-units-grids.docx: a section each on a grid of lines, of lines
    // and characters, of characters and of the default type, all with a pitch of 18 pt.
    // Word's formatting gives w:beforeLines 100 beside 6 pt 18, 18, 18 and 12 pt of space
    // before, and 6 pt alone 6 pt in each (#761).
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules/E-paragraph-units-grids.docx");
    let document = Document::open(path).unwrap();
    let translation = document.to_layout_ir();
    let before: Vec<Vec<Pt>> = translation
        .document()
        .sections()
        .iter()
        .map(|section| {
            section
                .blocks()
                .iter()
                .filter_map(|block| match block {
                    ir::Block::Paragraph(paragraph) => Some(paragraph.props().spacing().before()),
                    _ => None,
                })
                .filter(|before| *before != Pt(0.0))
                .collect()
        })
        .collect();
    assert_eq!(
        before,
        [
            [Pt(18.0), Pt(6.0)],
            [Pt(18.0), Pt(6.0)],
            [Pt(18.0), Pt(6.0)],
            [Pt(12.0), Pt(6.0)],
        ]
    );
}
