//! The lines and horizontal rules of `word-rules/E-cut-lines-shapes.docx` where Word's
//! reference draws them. It reads `tests/corpus` and `tests/fonts` at the root of the
//! repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Compression, Document, RenderOptions};

/// The rule document rendered with the test fonts, its streams not compressed.
fn rendered() -> officewright_doc::Result<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let document = Document::open(root.join("tests/corpus/word-rules/E-cut-lines-shapes.docx"))?;
    let options = RenderOptions::new()
        .with_system_fonts(false)
        .with_font_dir(root.join("tests/fonts"))
        .with_compression(Compression::None);
    let (pdf, _) = document.save_pdf_bytes(&options)?;
    Ok(String::from_utf8_lossy(&pdf).into_owned())
}

/// The numbers of the operators of a content stream that come before `operator`, in order:
/// `x y w h re` for each rectangle, `x y m` for each start of a line.
fn operands(pdf: &str, operator: &str) -> Vec<Vec<f64>> {
    pdf.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_ascii_whitespace().collect();
            let (last, numbers) = words.split_last()?;
            (*last == operator)
                .then(|| numbers.iter().map(|word| word.parse::<f64>()).collect())
                .and_then(Result::ok)
        })
        .collect()
}

/// Every line and rule within `tolerance` of Word's, and nothing else drawn: `found` and
/// `expected` in the order the pages draw them.
fn assert_near(found: &[Vec<f64>], expected: &[&[f64]], tolerance: f64) {
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (got, want) in found.iter().zip(expected) {
        assert!(
            got.len() == want.len()
                && got
                    .iter()
                    .zip(*want)
                    .all(|(a, b)| (a - b).abs() <= tolerance),
            "{got:?} against Word's {want:?}"
        );
    }
}

#[test]
fn draws_lines_and_rules_where_word_draws_them() -> officewright_doc::Result<()> {
    let pdf = rendered()?;
    // Word's reference PDF (SHA-256 in tests/corpus/SOURCES.md), from the bottom of the A4
    // page: the rule's fill of 451.3 by 1.55 pt at the margin with its top band, its left
    // and right bands down and its bottom band, then the half rule of 225.6 by 1.6 pt,
    // centred; ours are 1.5 pt high, their bottom where Word's is.
    let fills: Vec<Vec<f64>> = operands(&pdf, "re")
        .into_iter()
        .filter(|rect| rect.get(2).is_some_and(|width| *width > 100.0))
        .collect();
    assert_near(
        &fills,
        &[
            &[72.0, 706.67, 451.3, 1.5],
            &[72.0, 707.93, 451.3, 0.24],
            &[72.0, 706.67, 451.3, 0.24],
            &[184.8, 641.02, 225.6, 1.5],
            &[184.8, 642.28, 225.6, 0.24],
            &[184.8, 641.02, 225.6, 0.24],
        ],
        0.1,
    );
    // The lines, from 72 to 504 pt across, at Word's heights: the inline DrawingML lines
    // on the baseline, the floating ones 6 pt below their paragraph's top, the inline VML
    // lines at the top of their line and the floating ones 6 pt below their paragraph's
    // top. The highest is the last, on page 2.
    let starts = operands(&pdf, "m");
    let ends = operands(&pdf, "l");
    let mut lines: Vec<Vec<f64>> = starts
        .iter()
        .zip(&ends)
        .map(|(start, end)| [start.as_slice(), end.as_slice()].concat())
        .collect();
    // Down the pages, whatever order they are drawn in.
    lines.sort_by(|a, b| b[1].total_cmp(&a[1]));
    let line = |y: f64| [72.0, y, 504.0, y];
    let expected: Vec<[f64; 4]> = [
        723.62, 575.74, 510.03, 435.37, 356.23, 296.52, 230.82, 145.67,
    ]
    .into_iter()
    .map(line)
    .collect();
    let expected: Vec<&[f64]> = expected.iter().map(|line| line.as_slice()).collect();
    assert_near(&lines, &expected, 0.1);
    // Solid, dashed by turns: 4 widths on and 3 off, as Word dashes them.
    assert_eq!(pdf.matches("[4 3] 0 d").count(), 4);
    Ok(())
}
