//! Horizontal rules in table cells, headers and the body where Word's references of
//! `word-rules/E-rule-cell-width.docx` and `E-rule-hmerge.docx` draw them. It reads
//! `tests/corpus`, `tests/fonts` and `tests/fonts-word` at the root of the repository, so it
//! is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Compression, Document, RenderOptions};

/// Where a rule starts and ends across the page: the first and the last column of pixels of
/// Word's page, drawn at 110 dpi, that it covers.
type Across = (u32, u32);

/// The rules of cases 01 to 75 of `E-rule-cell-width`, in order: in the body, in cells of 100
/// and 250 pt, in cells nested in one of 300 pt, in a header, and in cells of 200 pt, without a
/// width, with one in the style, and with a share, aligned left, centred and right. The page is
/// 910 pixels wide: the rules from 0 or to 909 run past its edge.
#[rustfmt::skip]
const CELL_WIDTH: [Across; 75] = [
    (110, 798), (110, 454), (110, 281), (110, 799), (110, 798), (110, 798), (282, 627),
    (368, 540), (110, 799), (110, 798), (110, 799), (455, 798), (627, 799), (110, 798),
    (110, 798), (339, 909), (339, 682), (339, 510), (339, 909), (339, 909), (62, 750),
    (235, 578), (321, 492), (62, 750), (62, 750), (0, 475), (130, 475), (303, 475),
    (0, 475), (0, 475), (339, 909), (339, 682), (339, 510), (339, 909), (339, 909),
    (177, 866), (349, 693), (435, 607), (177, 866), (177, 865), (14, 703), (359, 703),
    (532, 703), (14, 703), (14, 703), (71, 759), (243, 588), (329, 500), (71, 759),
    (71, 760), (185, 874), (358, 701), (444, 615), (185, 873), (185, 873), (347, 909),
    (0, 482), (62, 750), (235, 578), (321, 492), (62, 750), (62, 750), (177, 865),
    (349, 692), (435, 607), (177, 866), (177, 866), (138, 827), (339, 909), (0, 626),
    (311, 655), (311, 654), (138, 827), (138, 828), (193, 799),
];
/// The rule of case 79, in a cell of 100 pt in the first of two columns.
const IN_COLUMN: Across = (138, 455);

/// The rules of `E-rule-hmerge`, those at one height, in the cells of one row, together.
#[rustfmt::skip]
const HMERGE: [Across; 30] = [
    (0, 893), (0, 894), (0, 894), (0, 893), (0, 893), (0, 894), (0, 893), (0, 893),
    (0, 798), (0, 799), (0, 894), (0, 894), (0, 798), (0, 798), (0, 893), (0, 894),
    (52, 740), (52, 741), (0, 893), (0, 894), (52, 740), (52, 741), (0, 893), (0, 894),
    (0, 608), (0, 607), (0, 684), (0, 684), (52, 740), (52, 740),
];

/// The rules of a rule document as we draw them, in the order of the pages: where each starts
/// and ends, in points from the page's left edge, and its height above the page's foot.
fn rules(name: &str) -> officewright_doc::Result<Vec<[f64; 3]>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let document = Document::open(root.join("tests/corpus/word-rules").join(name))?;
    let options = RenderOptions::new()
        .with_system_fonts(false)
        .with_font_dir(root.join("tests/fonts-word/noto-truetype"))
        .with_font_dir(root.join("tests/fonts"))
        .with_compression(Compression::None);
    let (pdf, _) = document.save_pdf_bytes(&options)?;
    let pdf = String::from_utf8_lossy(&pdf);
    // The fill of a rule: a rectangle 1.5 pt high (`x y w h re`).
    let rules = pdf.lines().filter_map(|line| {
        let numbers = line.strip_suffix(" re")?.split_ascii_whitespace();
        let numbers: Vec<f64> = numbers.map(str::parse).collect::<Result<_, _>>().ok()?;
        let [x, y, width, height] = numbers[..] else {
            return None;
        };
        ((height - 1.5).abs() < 0.01 && width > 40.0).then_some([x, x + width, y])
    });
    Ok(rules.collect())
}

/// Asserts that each rule of `found` starts and ends within a pixel of Word's in `expected`.
#[track_caller]
fn assert_across(found: &[[f64; 3]], expected: &[Across]) {
    assert_eq!(found.len(), expected.len(), "{found:?}");
    let points = |pixels: u32| f64::from(pixels) * 72.0 / 110.0;
    for (index, (found, expected)) in found.iter().zip(expected).enumerate() {
        let (start, end) = (points(expected.0), points(expected.1 + 1));
        assert!(
            (found[0] - start).abs() < 1.0 && (found[1] - end).abs() < 1.0,
            "rule {index}: {found:?} against Word's {start} to {end}"
        );
    }
}

#[test]
fn draws_rules_in_cells_as_wide_as_the_section_s_text_where_word_draws_them()
-> officewright_doc::Result<()> {
    let rules = rules("E-rule-cell-width.docx")?;
    // Cases 76 to 78 are left out: the layout draws no table in a text box yet, keeps the
    // column of a rule as wide as the grid says in a table fitted to its content, and cuts a
    // rule off at the sides of its cell in a row of exact height.
    let first = rules.get(..CELL_WIDTH.len()).unwrap_or(&rules);
    assert_across(first, &CELL_WIDTH);
    let last = rules.last().copied();
    assert_across(last.as_slice(), &[IN_COLUMN]);
    Ok(())
}

#[test]
fn draws_rules_in_cells_merged_by_h_merge_where_word_draws_them() -> officewright_doc::Result<()> {
    let rules = rules("E-rule-hmerge.docx")?;
    // How many rules each case has, two to a cell: cases 01 to 06 have a row with a merged
    // cell, of two columns or of all three, over one of three cells, and the last three have
    // one cell each.
    let cases = [10, 10, 10, 10, 8, 8, 2, 2, 2];
    assert_eq!(rules.len(), cases.iter().sum::<usize>());
    let mut rest = rules.as_slice();
    let mut together: Vec<[f64; 3]> = Vec::new();
    for count in cases {
        let (case, after) = rest.split_at(count);
        rest = after;
        let mut heights: Vec<[f64; 3]> = Vec::new();
        for rule in case {
            match heights.iter_mut().find(|it| (it[2] - rule[2]).abs() < 0.01) {
                Some(it) => *it = [it[0].min(rule[0]), it[1].max(rule[1]), it[2]],
                None => heights.push(*rule),
            }
        }
        together.extend(heights);
    }
    assert_across(&together, &HMERGE);
    Ok(())
}
