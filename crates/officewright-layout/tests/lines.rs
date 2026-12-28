//! Lines of paragraphs against Word's: where lines end, how high they are, where their
//! words and tabs are. With the test fonts of tests/fonts/ at the repository root, which
//! keep their own licenses (THIRD-PARTY-NOTICES.md) and are not part of this crate, and
//! Word's reference renders of tests/corpus/word-rules/; so this test is not in the
//! published crate. The rule documents are in Calibri, whose metrics Carlito shares.
#![cfg(feature = "fuzzing")]

use officewright_core::Pt;
use officewright_font::FontBook;
use officewright_layout::fuzzing::{self, LaidOut};
use officewright_layout::ir::{
    CompatMode, Document, DocumentSettings, Indent, Inline, LineSpacing, Paragraph, ParagraphProps,
    RunFonts, RunStyle, RunStyleId, Spacing, TabStop,
};

mod common;

use common::{TestResult, WordLine, book, random_paragraph, word_lines, word_lines_in};

/// The width of the text of the rule documents: A4 with 1 inch margins.
const TEXT_WIDTH: f64 = (11906.0 - 2.0 * 1440.0) / 20.0;
/// The left margin of the rule documents.
const MARGIN: f64 = 72.0;
/// How far Word's lines may be from ours: the printer's grid of 600 dots per inch, on
/// which two lines' places are rounded, and the rounding of the coordinates `pdftotext`
/// writes.
const GRID: f64 = 0.15;
/// How far Word's words may be from ours along a line, from the line's first word: Word
/// starts each word on the printer's grid (the glyphs within it keep their advances
/// unrounded), which along whole lines of `E-tab-hanging` keeps them within 0.15 pt of
/// Carlito's advances.
const WORD_GRID: f64 = 0.2;

/// A document with Calibri 11, the rule documents' default, and its run style.
fn calibri(size: f64) -> (Document, RunStyleId) {
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(size))
            .with_size_complex_script(Pt(size)),
    );
    (document, style)
}

fn lay_out(book: &FontBook, document: &Document, paragraph: &Paragraph) -> LaidOut {
    fuzzing::lay_out(book, document, paragraph, TEXT_WIDTH)
}

/// A paragraph of `lines`, separated by line breaks, with `spacing`.
fn broken_lines(style: RunStyleId, lines: &[String], spacing: LineSpacing) -> Paragraph {
    let mut inlines = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            inlines.push(Inline::line_break(Default::default(), style));
        }
        inlines.push(Inline::text(line.clone(), style));
    }
    Paragraph::new(style)
        .with_props(ParagraphProps::default().with_spacing(Spacing::default().with_line(spacing)))
        .with_inlines(inlines)
}

/// The baselines of the lines of `paragraphs`, laid out one under the other from 0.
fn baselines(book: &FontBook, document: &Document, paragraphs: &[Paragraph]) -> Vec<f64> {
    let mut top = 0.0;
    let mut baselines = Vec::new();
    for paragraph in paragraphs {
        for line in lay_out(book, document, paragraph).lines() {
            baselines.push(top + line.baseline());
            top += line.height();
        }
    }
    baselines
}

/// Checks the line spacing of rule document `name` (`E-line-exact` and the others):
/// a reference line, then for each value a paragraph of four lines and a reference
/// line, all in Calibri 11; Word's lines must be as far apart as ours.
fn check_line_rule(
    name: &str,
    label: &str,
    values: &[(f64, LineSpacing)],
    tolerance: f64,
) -> TestResult {
    let book = book()?;
    let word = word_lines(name)?;
    let (document, style) = calibri(11.0);
    let single = LineSpacing::Multiple(1.0);
    let mut paragraphs = vec![broken_lines(
        style,
        &["Reference line above the first case, single line spacing.".to_owned()],
        single,
    )];
    for &(value, spacing) in values {
        let case = (1..=4)
            .map(|n| format!("{label} {value}, line {n}: Hamburgefonts gjpqy"))
            .collect::<Vec<_>>();
        paragraphs.push(broken_lines(style, &case, spacing));
        paragraphs.push(broken_lines(
            style,
            &[format!("Reference line after {label} {value}.")],
            single,
        ));
    }
    let ours = baselines(&book, &document, &paragraphs);
    // Word's lines of the cases, on its first page, in order; the tops of lines of one
    // font and size are their baselines moved by the same amount.
    // Only the texts differ from ours, which does not move the lines.
    let tops: Vec<f64> = word
        .iter()
        .take_while(|line| line.page == 1 && !line.text.contains(" with a"))
        .map(|line| line.top)
        .collect();
    assert!(tops.len() >= 10, "{name}: {} lines of Word's", tops.len());
    for (index, (pair, word_pair)) in ours.windows(2).zip(tops.windows(2)).enumerate() {
        let (Some(a), Some(b), Some(c), Some(d)) = (
            pair.first(),
            pair.get(1),
            word_pair.first(),
            word_pair.get(1),
        ) else {
            continue;
        };
        let (ours, words) = (b - a, d - c);
        assert!(
            (ours - words).abs() <= tolerance,
            "{name}: line {} is {ours:.3} pt below the one before, Word's {words:.3}",
            index + 1
        );
    }
    Ok(())
}

#[test]
fn exact_line_spacing_is_words() -> TestResult {
    // Word's baseline of 8 pt lines is 0.15 to 0.19 pt lower than 80 % of the height,
    // which fits its 12, 20 and 30 pt lines within 0.05 pt: open until more sizes are
    // rendered, so the tolerance here is wider than the printer's grid.
    let values = [8.0, 12.0, 20.0, 30.0].map(|pt| (pt, LineSpacing::Exact(Pt(pt))));
    check_line_rule("E-line-exact", "exact", &values, 0.2)
}

#[test]
fn at_least_line_spacing_is_words() -> TestResult {
    let values = [6.0, 12.0, 14.0, 20.0, 30.0].map(|pt| (pt, LineSpacing::AtLeast(Pt(pt))));
    check_line_rule("E-line-at-least", "atLeast", &values, GRID)
}

#[test]
fn multiple_line_spacing_is_words() -> TestResult {
    let values = [120.0, 200.0, 240.0, 259.0, 276.0, 360.0, 480.0, 720.0]
        .map(|line| (line, LineSpacing::Multiple(line / 240.0)));
    check_line_rule("E-line-multiple", "multiple", &values, GRID)
}

#[test]
fn tabs_and_the_wrapped_line_are_where_word_puts_them() -> TestResult {
    let book = book()?;
    let word = word_lines("E-tab-hanging")?;
    let (document, style) = calibri(11.0);
    let rest = " The text after the tab shows where the tab ended, and the wrapped second line \
                shows where the hanging indent puts the text of the following lines.";
    let cases: [(&str, &str, Indent, Vec<TabStop>); 5] = [
        (
            "Case A: typed label, hanging indent 50 pt, no custom tab stops.",
            "1.1",
            Indent::default()
                .with_start(Pt(50.0))
                .with_first_line(Pt(-50.0)),
            Vec::new(),
        ),
        (
            "Case C: typed label wider than the 50 pt hanging indent.",
            "Clause 12.3.4",
            Indent::default()
                .with_start(Pt(50.0))
                .with_first_line(Pt(-50.0)),
            Vec::new(),
        ),
        (
            "Case D: typed label, hanging indent 50 pt, custom tab stop at 75 pt.",
            "1.1",
            Indent::default()
                .with_start(Pt(50.0))
                .with_first_line(Pt(-50.0)),
            vec![TabStop::default().with_position(Pt(75.0))],
        ),
        (
            "Case E: typed label, first-line indent 25 pt, no hanging indent.",
            "1.1",
            Indent::default().with_first_line(Pt(25.0)),
            Vec::new(),
        ),
        (
            "Case F: typed label, left indent 100 pt, hanging 50 pt.",
            "1.1",
            Indent::default()
                .with_start(Pt(100.0))
                .with_first_line(Pt(-50.0)),
            Vec::new(),
        ),
    ];
    for (case, label, indent, tabs) in cases {
        let paragraph = Paragraph::new(style)
            .with_props(
                ParagraphProps::default()
                    .with_indent(indent)
                    .with_tabs(tabs),
            )
            .with_inlines([
                Inline::text(label, style),
                Inline::tab(style),
                Inline::text(format!("{case}{rest}"), style),
            ]);
        let ours = lay_out(&book, &document, &paragraph);
        let words_line = word
            .iter()
            .position(|line| line.text.contains(&case[..7]))
            .ok_or("case not in Word's render")?;
        // Word's lines of the case: the label's line, which holds the case's first
        // words, and the next.
        let theirs: Vec<&WordLine> = word.iter().skip(words_line).take(2).collect();
        let lines = ours.lines();
        assert!(lines.len() >= 2, "{case}: {} lines", lines.len());
        for (line, word_line) in lines.iter().zip(&theirs) {
            let ours: Vec<(&str, f64)> = line
                .words()
                .iter()
                .map(|word| (word.text(), word.start() + MARGIN))
                .collect();
            // The first word where Word's is, the others as far from it as Word's.
            let (Some(first), Some(word_first)) = (ours.first(), word_line.words.first()) else {
                continue;
            };
            assert!(
                (first.1 - word_first.1).abs() <= GRID,
                "{case}: the line starts at {:.2}, Word's at {:.2}",
                first.1,
                word_first.1
            );
            for (word, (text, start, _)) in ours.iter().zip(&word_line.words) {
                assert_eq!(word.0, text, "{case}: words of a line");
                let (ours, theirs) = (word.1 - first.1, start - word_first.1);
                assert!(
                    (ours - theirs).abs() <= WORD_GRID,
                    "{case}: {:?} {ours:.2} pt after the line's start, Word's {theirs:.2}",
                    word.0
                );
            }
            assert_eq!(
                line.words().len(),
                word_line.words.len(),
                "{case}: the line \"{}\" ends where Word's \"{}\" does",
                line.text(),
                word_line.text
            );
        }
    }
    Ok(())
}

#[test]
fn advances_are_not_rounded() -> TestResult {
    // E-advance-rounding: 100 'i', 100 '.', 30 'm' and 50 '0' in Calibri at four sizes;
    // rounding each advance to twips would make 100 'i' at 10 pt 0.67 pt wider.
    let book = book()?;
    let word = word_lines("E-advance-rounding-15")?;
    for line in &word {
        let Some((run, label)) = line.text.split_once(' ') else {
            continue;
        };
        if !label.starts_with("Calibri") {
            continue;
        }
        let size: f64 = label
            .trim_start_matches("Calibri ")
            .split(' ')
            .next()
            .ok_or("no size")?
            .parse()?;
        let (document, style) = calibri(size);
        let paragraph = Paragraph::new(style).with_inlines([Inline::text(run, style)]);
        let ours = lay_out(&book, &document, &paragraph);
        let ours = ours
            .lines()
            .first()
            .and_then(|line| line.words().first())
            .ok_or("no word")?;
        let theirs = line.words.first().ok_or("no word")?;
        let (ours, theirs) = (ours.end() - ours.start(), theirs.2 - theirs.1);
        assert!(
            (ours - theirs).abs() <= 0.4,
            "{label}: {ours:.3} pt wide, Word's {theirs:.3}"
        );
    }
    Ok(())
}

/// A document whose text is in Liberation Sans at `size`, and that style.
fn liberation(size: f64) -> (Document, RunStyleId) {
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(size)),
    );
    (document, style)
}

/// A paragraph of `inlines` with `props`.
fn paragraph(style: RunStyleId, props: ParagraphProps, inlines: Vec<Inline>) -> Paragraph {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
}

/// The width of `text` in `style` of `document` on a line of its own.
fn width_of(book: &FontBook, document: &Document, style: RunStyleId, text: &str) -> f64 {
    let alone = paragraph(
        style,
        ParagraphProps::default(),
        vec![Inline::text(text, style)],
    );
    fuzzing::lay_out(book, document, &alone, 10_000.0)
        .lines()
        .first()
        .map_or(0.0, |line| line.width())
}

/// The advance of a space in `style` of `document`: a space on its own hangs and has no
/// width on its line.
fn space_width(book: &FontBook, document: &Document, style: RunStyleId) -> f64 {
    width_of(book, document, style, "a b") - width_of(book, document, style, "ab")
}

const SENTENCE: &str = "The quick brown fox jumps over the lazy dog and keeps running \
                        through the long grass until the evening comes over the hills.";

#[test]
fn lines_end_at_the_last_word_that_fits_and_spaces_hang() -> TestResult {
    let book = book()?;
    let (document, style) = liberation(11.0);
    let width = 150.0;
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(SENTENCE, style)],
        ),
        width,
    );
    let lines = laid.lines();
    assert!(lines.len() > 3);
    let text: String = lines.iter().map(|line| line.text()).collect();
    assert_eq!(text, SENTENCE, "every character is on one line");
    for pair in lines.windows(2) {
        let (Some(line), Some(next)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        assert!(
            line.width() <= width,
            "{:?} is {} wide",
            line.text(),
            line.width()
        );
        assert_eq!(line.end(), "wrap");
        // The space at the end hangs: the width ends at the last word.
        assert!(line.text().ends_with(' '));
        let last = line.words().last().ok_or("no word")?;
        assert!((line.width() - last.end()).abs() < 1e-9);
        // The next line's first word would not have fitted.
        let first = next.words().first().ok_or("no word")?;
        let space = space_width(&book, &document, style);
        assert!(line.width() + space + (first.end() - first.start()) > width);
    }
    assert_eq!(lines.last().map(|line| line.end()), Some("paragraph"));
    // Many spaces at the end of a line hang past it, however many.
    let spaces = format!("word{} next", " ".repeat(200));
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(spaces, style)],
        ),
        width,
    );
    let first = laid.lines().first().ok_or("no line")?;
    assert_eq!(first.words().len(), 1);
    assert!(first.width() < 30.0);
    assert!(laid.report().is_empty());
    Ok(())
}

#[test]
fn a_line_does_not_end_right_after_a_solidus() -> TestResult {
    // contract-ec-data-processing-clauses-el: Word takes «της/των» to the next line whole
    // where «της/» would fit on the line. Here "Word and/" fits on a line, "Word and/or"
    // does not.
    let book = book()?;
    let (document, style) = liberation(11.0);
    let width = (width_of(&book, &document, style, "Word and/")
        + width_of(&book, &document, style, "Word and/or"))
        / 2.0;
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text("Word and/or", style)],
        ),
        width,
    );
    let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines, ["Word ", "and/or"]);
    Ok(())
}

#[test]
fn a_word_wider_than_the_line_breaks_where_it_reaches_the_end() -> TestResult {
    let book = book()?;
    let (document, style) = liberation(11.0);
    let word = "Donaudampfschifffahrtsgesellschaftskapitän";
    let width = width_of(&book, &document, style, word) / 2.5;
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(word, style)],
        ),
        width,
    );
    let lines = laid.lines();
    assert_eq!(lines.len(), 3);
    for line in lines {
        assert!(line.width() <= width + 1e-9);
    }
    // Each line is full: the next character would not have fitted.
    let first = lines.first().ok_or("no line")?;
    let next_char = lines
        .get(1)
        .and_then(|line| line.text().chars().next())
        .ok_or("no next")?;
    let next_width = width_of(&book, &document, style, &next_char.to_string());
    assert!(first.width() + next_width > width);
    assert_eq!(
        lines.iter().map(|line| line.text()).collect::<String>(),
        word
    );
    // A word fits on no line of a column narrower than its first character: one
    // character a line, and the overflow is reported.
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text("WW", style)],
        ),
        1.0,
    );
    assert_eq!(laid.lines().len(), 2);
    let kinds: Vec<_> = laid.report().iter().map(|entry| entry.kind()).collect();
    assert_eq!(kinds, [officewright_layout::ReportKind::Overflow]);
    Ok(())
}

#[test]
fn a_line_that_ends_at_a_soft_hyphen_shows_a_hyphen() -> TestResult {
    let book = book()?;
    let (document, style) = liberation(11.0);
    let text = "Donau\u{00AD}dampf\u{00AD}schiff";
    let head = width_of(&book, &document, style, "Donaudampf-");
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(text, style)],
        ),
        head + 1.0,
    );
    let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines, ["Donau\u{00AD}dampf\u{00AD}-", "schiff"]);
    let first = laid.lines().first().ok_or("no line")?;
    assert!(
        (first.width() - head).abs() < 0.01,
        "{} against {head}",
        first.width()
    );
    // Without the room for the hyphen, the line ends at the soft hyphen before.
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(text, style)],
        ),
        head - 0.5,
    );
    let first = laid.lines().first().ok_or("no line")?;
    assert_eq!(first.text(), "Donau\u{00AD}-");
    Ok(())
}

fn aligned(alignment: officewright_layout::ir::Alignment) -> ParagraphProps {
    ParagraphProps::default().with_alignment(alignment)
}

#[test]
fn justified_lines_fill_the_width_but_the_last() -> TestResult {
    use officewright_layout::ir::{Alignment, BreakClear, CompatFlag, DocumentSettings};

    let book = book()?;
    let (document, style) = liberation(11.0);
    let width = 200.0;
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            aligned(Alignment::Both),
            vec![Inline::text(SENTENCE, style)],
        ),
        width,
    );
    let lines = laid.lines();
    let (last, wrapped) = lines.split_last().ok_or("no line")?;
    for line in wrapped {
        assert!(
            (line.width() - width).abs() < 1e-6,
            "{:?}: {}",
            line.text(),
            line.width()
        );
        let last_word = line.words().last().ok_or("no word")?;
        assert!((last_word.end() - width).abs() < 1e-6);
        // The spaces between the words are all as wide.
        let gaps: Vec<f64> = line
            .words()
            .windows(2)
            .filter_map(|pair| Some(pair.get(1)?.start() - pair.first()?.end()))
            .collect();
        let (min, max) = gaps.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &gap| {
            (lo.min(gap), hi.max(gap))
        });
        assert!(max - min < 1e-6, "{gaps:?}");
    }
    assert!(
        last.width() < width - 10.0,
        "the last line is not justified"
    );
    // A line that ends in a line break is justified, unless the document says not to.
    let inlines = vec![
        Inline::text("one two three", style),
        Inline::line_break(BreakClear::None, style),
        Inline::text("four", style),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(style, aligned(Alignment::Both), inlines.clone()),
        width,
    );
    assert!((laid.lines().first().ok_or("no line")?.width() - width).abs() < 1e-6);
    let settings =
        DocumentSettings::default().with_compat_flags([CompatFlag::DoNotExpandShiftReturn]);
    let mut legacy = Document::new(settings);
    let style = legacy.add_run_style(document.run_style(style).cloned().ok_or("no style")?);
    let inlines: Vec<Inline> = vec![
        Inline::text("one two three", style),
        Inline::line_break(BreakClear::None, style),
        Inline::text("four", style),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &legacy,
        &paragraph(style, aligned(Alignment::Both), inlines),
        width,
    );
    assert!(laid.lines().first().ok_or("no line")?.width() < width - 50.0);
    // Nor is a line that ends in a page break.
    let inlines = vec![
        Inline::text("one two three", style),
        Inline::page_break(style),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &legacy,
        &paragraph(style, aligned(Alignment::Both), inlines),
        width,
    );
    assert_eq!(laid.lines().len(), 1);
    assert!(laid.lines().first().ok_or("no line")?.width() < width - 50.0);
    Ok(())
}

#[test]
fn distributed_lines_fill_the_width_the_last_too_and_centred_lines_are_centred() -> TestResult {
    use officewright_layout::ir::Alignment;

    let book = book()?;
    let (document, style) = liberation(11.0);
    let width = 200.0;
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            aligned(Alignment::Distribute),
            vec![Inline::text("abc def", style)],
        ),
        width,
    );
    let line = laid.lines().first().ok_or("no line")?;
    assert!((line.width() - width).abs() < 1e-6);
    let last = line.words().last().ok_or("no word")?;
    assert!(
        (last.end() - width).abs() < 1e-6,
        "no room after the last character"
    );
    let natural = width_of(&book, &document, style, "Centred");
    for (alignment, start) in [
        (Alignment::Center, (width - natural) / 2.0),
        (Alignment::End, width - natural),
        (Alignment::Start, 0.0),
    ] {
        let laid = fuzzing::lay_out(
            &book,
            &document,
            &paragraph(
                style,
                aligned(alignment),
                vec![Inline::text("Centred  ", style)],
            ),
            width,
        );
        let word = laid
            .lines()
            .first()
            .and_then(|line| line.words().first())
            .ok_or("no word")?;
        assert!(
            (word.start() - start).abs() < 1e-6,
            "{alignment:?}: {}",
            word.start()
        );
    }
    Ok(())
}

#[test]
fn end_centre_and_decimal_tabs_align_the_text_after_them() -> TestResult {
    use officewright_layout::ir::TabKind;

    let book = book()?;
    let (document, style) = liberation(11.0);
    let stop = |kind| {
        ParagraphProps::default()
            .with_tabs([TabStop::default().with_position(Pt(200.0)).with_kind(kind)])
    };
    let lay = |kind, after: &str| {
        fuzzing::lay_out(
            &book,
            &document,
            &paragraph(
                style,
                stop(kind),
                vec![
                    Inline::text("Total", style),
                    Inline::tab(style),
                    Inline::text(after, style),
                ],
            ),
            400.0,
        )
    };
    let words = |laid: &LaidOut| -> Vec<(String, f64, f64)> {
        laid.lines()
            .first()
            .map(|line| {
                line.words()
                    .iter()
                    .map(|word| (word.text().to_owned(), word.start(), word.end()))
                    .collect()
            })
            .unwrap_or_default()
    };
    // End: the text ends at the stop.
    let laid = lay(TabKind::End, "1234.50");
    let amount = words(&laid).pop().ok_or("no amount")?;
    assert!((amount.2 - 200.0).abs() < 1e-6, "{amount:?}");
    // Centre: the text is centred on the stop.
    let laid = lay(TabKind::Center, "1234.50");
    let amount = words(&laid).pop().ok_or("no amount")?;
    assert!(
        ((amount.1 + amount.2) / 2.0 - 200.0).abs() < 1e-6,
        "{amount:?}"
    );
    // Decimal: the separator is at the stop, and without one the end of the number.
    let laid = lay(TabKind::Decimal, "1234.50");
    let amount = words(&laid).pop().ok_or("no amount")?;
    let whole = width_of(&book, &document, style, "1234");
    assert!((amount.1 + whole - 200.0).abs() < 1e-6, "{amount:?}");
    let laid = lay(TabKind::Decimal, "1234 EUR");
    let number = words(&laid).get(1).cloned().ok_or("no number")?;
    assert!((number.2 - 200.0).abs() < 1e-6, "{number:?}");
    // The tab spans from the end of "Total" to the start of the text after it.
    let laid = lay(TabKind::End, "9");
    let line = laid.lines().first().ok_or("no line")?;
    let (Some(total), Some(nine), Some(tab)) = (
        line.words().first(),
        line.words().get(1),
        line.tabs().first(),
    ) else {
        return Err("pieces".into());
    };
    assert!((tab.0 - total.end()).abs() < 1e-6 && (tab.1 - nine.start()).abs() < 1e-6);
    Ok(())
}

#[test]
fn a_table_cell_aligns_text_without_a_tab_character_at_its_single_decimal_stop() -> TestResult {
    use officewright_core::PageSize;
    use officewright_layout::ir::{
        Alignment, Block, Cell, Margins, PageSetup, PreferredWidth, Row, Section, TabKind, Table,
        TableLayout, TableProps,
    };

    // The cases of `E-tab-decimal-cell` (#790): Calibri 11 in cells of 200 pt and in the
    // body. `x` is where the first glyph is, from where text without a tab stop starts.
    let book = book()?;
    let x = |in_cell: bool, alignment: Alignment, stops: &[(f64, TabKind)], text: &str| {
        let (mut document, style) = calibri(11.0);
        let props = ParagraphProps::default()
            .with_alignment(alignment)
            .with_tabs(stops.iter().map(|&(position, kind)| {
                TabStop::default()
                    .with_position(Pt(position))
                    .with_kind(kind)
            }));
        let mut inlines = Vec::new();
        for (index, part) in text.split('\t').enumerate() {
            if index > 0 {
                inlines.push(Inline::tab(style));
            }
            if !part.is_empty() {
                inlines.push(Inline::text(part, style));
            }
        }
        let plain = Paragraph::new(style).with_inlines([Inline::text("Plain", style)]);
        let blocks: Vec<Block> = vec![plain.into(), paragraph(style, props, inlines).into()];
        let blocks = if in_cell {
            let table = Table::default()
                .with_grid([Pt(200.0)])
                .with_props(
                    TableProps::default()
                        .with_width(PreferredWidth::Points(Pt(200.0)))
                        .with_layout(TableLayout::Fixed),
                )
                .with_rows([Row::default().with_cells([Cell::default().with_blocks(blocks)])]);
            vec![table.into()]
        } else {
            blocks
        };
        let page = PageSetup::new(PageSize::new(Pt(595.3), Pt(841.9)))
            .with_margins(Margins::default().with_left(Pt(MARGIN)));
        document.add_section(Section::new(page).with_blocks(blocks));
        let laid = fuzzing::paginate(&book, &document, 2)?;
        let dump = laid.pages().first().ok_or("no page")?.text();
        // The glyphs are at `@x,y`, in twentieths of a point.
        let xs: Vec<f64> = dump
            .lines()
            .filter(|line| line.starts_with("glyphs "))
            .filter_map(|line| line.split_once('@')?.1.split_once(',')?.0.parse().ok())
            .collect();
        match (xs.first(), xs.get(1)) {
            (Some(plain), Some(first)) => Ok((first - plain) / 20.0),
            _ => Err(format!("two texts expected: {dump}")),
        }
    };
    let (document, style) = calibri(11.0);
    let width = |text: &str| width_of(&book, &document, style, text);
    let decimal = [(100.0, TabKind::Decimal)];
    let two = [(60.0, TabKind::Decimal), (150.0, TabKind::Decimal)];
    let start = Alignment::Start;
    for (what, x, expected) in [
        // Cases 01, 03 and 05: the decimal point at the stop, or the end of the number.
        (
            "an amount",
            x(true, start, &decimal, "1,234.50")?,
            100.0 - width("1,234"),
        ),
        (
            "a digit",
            x(true, start, &decimal, "7")?,
            100.0 - width("7"),
        ),
        (
            "three decimals",
            x(true, start, &decimal, "12,345.678")?,
            100.0 - width("12,345"),
        ),
        // Text too long for the room before the stop starts at the line's start, as in case 11.
        (
            "long text",
            x(true, start, &decimal, "The amount due this month")?,
            0.0,
        ),
        // Case 02: the tab character goes to the decimal stop, as in the body (case 25),
        // until it is known what it does in a cell. Case 10: text before it stays where it is.
        (
            "a tab first",
            x(true, start, &decimal, "\t1,234.50")?,
            100.0 - width("1,234"),
        ),
        (
            "text and a tab",
            x(true, start, &decimal, "Total\t1,234.50")?,
            0.0,
        ),
        // Cases 13, 18 and 21: two decimal stops, a centre and an end stop.
        ("two stops", x(true, start, &two, "1.5")?, 0.0),
        (
            "a centre stop",
            x(true, start, &[(100.0, TabKind::Center)], "1,234.50")?,
            0.0,
        ),
        (
            "an end stop",
            x(true, start, &[(150.0, TabKind::End)], "1,234.50")?,
            0.0,
        ),
        // Case 24: outside a table.
        ("the body", x(false, start, &decimal, "1,234.50")?, 0.0),
        // Hypotheses: a justified paragraph is aligned too; one at the end stays there, and a
        // stop past the end of the line aligns nothing.
        (
            "justified",
            x(true, Alignment::Both, &decimal, "1,234.50")?,
            100.0 - width("1,234"),
        ),
        (
            "a stop past the end",
            x(true, start, &[(300.0, TabKind::Decimal)], "1,234.50")?,
            0.0,
        ),
    ] {
        // The dump's places are rounded to twentieths of a point.
        assert!(
            (x - expected).abs() < 0.06,
            "{what}: {x}, expected {expected}"
        );
    }
    // Aligned at the end the text ends where text without a stop does.
    let end = |stops: &[(f64, TabKind)]| x(true, Alignment::End, stops, "1,234.50");
    assert_eq!(end(&decimal)?, end(&[])?);
    let centre = |stops: &[(f64, TabKind)]| x(true, Alignment::Center, stops, "1,234.50");
    assert_eq!(centre(&decimal)?, centre(&[])?);
    Ok(())
}

/// A document in compatibility mode `mode` whose text is in `family` at 11 pt, and that
/// style.
fn eleven_points_in(mode: CompatMode, family: &str) -> (Document, RunStyleId) {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new(family))
            .with_size(Pt(11.0)),
    );
    (document, style)
}

/// The text of each line of `laid`, and where its tabs start and end.
fn texts_and_tabs(laid: &LaidOut) -> Vec<(String, Vec<(f64, f64)>)> {
    laid.lines()
        .iter()
        .map(|line| (line.text().to_owned(), line.tabs().to_vec()))
        .collect()
}

#[test]
fn in_word_2013_a_tab_to_a_start_stop_past_the_end_starts_the_next_line() -> TestResult {
    use officewright_layout::ir::{
        AnchoredObject, HorizontalAnchor, ImageData, ImageFormat, ObjectContent, Picture, Size,
        TabKind, VerticalAnchor,
    };

    // E-tab-margin and E-tab-margin-alone, in mode 15: "before", a tab to a stop past
    // the margin, "after". Word ends the line before the tab, and the tab, alone on the
    // next line, reaches the end; "after" goes on the line after it.
    let book = book()?;
    let (document, style) = eleven_points_in(CompatMode::Word2013, "Liberation Sans");
    let props = ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(300.0))]);
    let inlines = vec![
        Inline::text("Name", style),
        Inline::tab(style),
        Inline::text("Value", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
    assert_eq!(
        texts_and_tabs(&laid),
        [
            ("Name".to_owned(), vec![]),
            ("\t".to_owned(), vec![(0.0, 200.0)]),
            ("Value".to_owned(), vec![])
        ]
    );
    // E-tab-margin, cases 4 to 8, in Carlito, Calibri's metric twin: "(" and two tabs
    // near the end of a line 451.3 pt long, to automatic stops. The line ends between
    // the tabs where the first one's stop is in the line, and before the first, after
    // "(", where it is not, so the text after them goes to the first or the second stop
    // of the next line.
    let (in_carlito, carlito) = eleven_points_in(CompatMode::Word2013, "Carlito");
    for (count, at) in [(86, 36.0), (88, 36.0), (90, 72.0), (92, 72.0), (94, 72.0)] {
        let inlines = vec![
            Inline::text(format!("{}(", "x".repeat(count)), carlito),
            Inline::tab(carlito),
            Inline::tab(carlito),
            Inline::text("end", carlito),
        ];
        let props = ParagraphProps::default();
        let laid = fuzzing::lay_out(
            &book,
            &in_carlito,
            &paragraph(carlito, props, inlines),
            451.3,
        );
        let lines = laid.lines();
        assert_eq!(lines.len(), 2, "{count} x");
        let end = lines
            .get(1)
            .and_then(|line| line.words().last())
            .ok_or("no end")?;
        assert_eq!((end.text(), end.start()), ("end", at), "{count} x");
    }
    // E-tab-margin, case 3: an end stop past the end is taken at the end of the line.
    let props = ParagraphProps::default().with_tabs([TabStop::default()
        .with_position(Pt(220.0))
        .with_kind(TabKind::End)]);
    let inlines = vec![
        Inline::text("before", style),
        Inline::tab(style),
        Inline::text("after", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
    let lines = laid.lines();
    assert_eq!(lines.len(), 1);
    let after = lines
        .first()
        .and_then(|line| line.words().last())
        .ok_or("no after")?;
    assert!((after.end() - 200.0).abs() < 1e-6, "{after:?}");
    // A floating object takes no room in the text (#476): before the tab it leaves the
    // line nothing that shows, so the tab stays on that line, a hypothesis until a Word
    // render.
    let (mut document, style) = eleven_points_in(CompatMode::Word2013, "Liberation Sans");
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let anchored = Inline::anchored(AnchoredObject::new(
        ObjectContent::Picture(Picture::new(image)),
        Size::new(Pt(10.0), Pt(10.0)),
        HorizontalAnchor::default(),
        VerticalAnchor::default(),
    ));
    let props = ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(300.0))]);
    let inlines = vec![anchored, Inline::tab(style), Inline::text("Value", style)];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
    assert_eq!(
        texts_and_tabs(&laid),
        [
            ("\t".to_owned(), vec![(0.0, 200.0)]),
            ("Value".to_owned(), vec![])
        ]
    );
    // A tab counts as what shows: after one to a stop in the line, the line ends before
    // a tab to a stop past its end, a hypothesis until a Word render.
    let props = ParagraphProps::default().with_tabs([
        TabStop::default().with_position(Pt(100.0)),
        TabStop::default().with_position(Pt(300.0)),
    ]);
    let inlines = vec![
        Inline::tab(style),
        Inline::tab(style),
        Inline::text("Value", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
    assert_eq!(
        texts_and_tabs(&laid),
        [
            ("\t".to_owned(), vec![(0.0, 100.0)]),
            ("\tValue".to_owned(), vec![(0.0, 100.0)])
        ]
    );
    // Tabs to centre and decimal stops past the end reach the end, and the text after
    // them wraps, as before, a hypothesis until a Word render.
    // A number without a separator aligns at a decimal stop as at an end stop, so it
    // would fit at a decimal stop taken at the end.
    for (kind, number) in [
        (TabKind::Center, "1.5"),
        (TabKind::Decimal, "1.5"),
        (TabKind::Decimal, "12"),
    ] {
        let props = ParagraphProps::default()
            .with_tabs([TabStop::default().with_position(Pt(300.0)).with_kind(kind)]);
        let inlines = vec![
            Inline::text("Name", style),
            Inline::tab(style),
            Inline::text(number, style),
        ];
        let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["Name\t", number], "{kind:?}");
        let tab = laid
            .lines()
            .first()
            .and_then(|line| line.tabs().first())
            .copied()
            .ok_or("no tab")?;
        assert_eq!(tab.1, 200.0, "{kind:?}");
    }
    Ok(())
}

#[test]
fn a_list_label_keeps_its_tab_past_the_end_in_every_mode() -> TestResult {
    use officewright_layout::ir::{
        Level, LevelAlignment, LevelTextPart, ListDefinition, ListInstance, ListItem, Suffix,
        TabKind,
    };

    // A label "1." and its tab, whose stop is past the end: no render shows it, so the
    // label's tab reaches the end in every mode (a hypothesis).
    let book = book()?;
    let labelled = |mode, stop: Option<TabStop>| {
        let (mut document, style) = eleven_points_in(mode, "Liberation Sans");
        let level = Level::default()
            .with_text([LevelTextPart::Literal("1.".into())])
            .with_alignment(LevelAlignment::Start)
            .with_suffix(Suffix::Tab);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let props = ParagraphProps::default().with_tabs(stop);
        let item = move |inlines: Vec<Inline>| {
            Paragraph::new(style)
                .with_props(props.clone())
                .with_list(Some(ListItem::new(instance, 0, style)))
                .with_inlines(inlines)
        };
        (document, style, item)
    };
    // Its tab to a start stop of the paragraph's own past the end, before mode 15, and to
    // an end stop past the end in mode 15, in a column 200 pt wide.
    let own = TabStop::default().with_position(Pt(300.0));
    let end = own.with_kind(TabKind::End);
    for (mode, stop) in [
        (CompatMode::Word2003, &own),
        (CompatMode::Word2007, &own),
        (CompatMode::Word2010, &own),
        (CompatMode::Word2013, &end),
    ] {
        let (document, style, item) = labelled(mode, Some(*stop));
        let laid = fuzzing::lay_out(
            &book,
            &document,
            &item(vec![Inline::text("Item text more", style)]),
            200.0,
        );
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["1.\t", "Item text more"], "{mode:?}");
    }
    // Before mode 15 a tab of the item's own text right after the label takes the
    // paragraph's own stop past the end, and the text after it goes there.
    let (document, style, item) = labelled(CompatMode::Word2007, Some(own));
    let inlines = vec![Inline::tab(style), Inline::text("Value more", style)];
    let laid = fuzzing::lay_out(&book, &document, &item(inlines), 200.0);
    let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines, ["1.\t\tValue ", "more"]);
    let ends: Vec<f64> = laid
        .lines()
        .first()
        .map(|line| line.tabs().iter().map(|tab| tab.1).collect())
        .unwrap_or_default();
    assert_eq!(ends, [200.0, 300.0]);
    // In mode 15 the line does not end before it, in a column 30 pt wide.
    let (document, style, item) = labelled(CompatMode::Word2013, None);
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &item(vec![Inline::text("Item text", style)]),
        30.0,
    );
    let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines.first(), Some(&"1.\t"), "{lines:?}");
    // Nor does the label count as what shows before a tab of the item's own text.
    let inlines = vec![Inline::tab(style), Inline::text("Item", style)];
    let laid = fuzzing::lay_out(&book, &document, &item(inlines), 30.0);
    let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(lines.first(), Some(&"1.\t\t"), "{lines:?}");
    Ok(())
}

#[test]
fn before_word_2013_a_justified_line_keeps_its_spaces_after_a_tab_past_the_end() -> TestResult {
    use officewright_layout::ir::Alignment;

    // A tab to a start stop of the paragraph's own past the end takes the text after it
    // past the end of the line, and the line ends at the next place it may end: a
    // justified line, which narrows its spaces to hold a word from mode 15 on, lays out
    // as a line aligned at its start, also with a space after the tab where the line may
    // not end, before "!", on a line that wraps and on the paragraph's last line.
    let book = book()?;
    for mode in [
        CompatMode::Word2003,
        CompatMode::Word2007,
        CompatMode::Word2010,
    ] {
        let (document, style) = eleven_points_in(mode, "Liberation Sans");
        let lay = |alignment, after: &str| {
            let props = ParagraphProps::default()
                .with_tabs([TabStop::default().with_position(Pt(300.0))])
                .with_alignment(alignment);
            let inlines = vec![
                Inline::text("Name Two", style),
                Inline::tab(style),
                Inline::text(after, style),
            ];
            fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0)
        };
        let words = |laid: &LaidOut| -> Vec<(String, f64)> {
            laid.lines()
                .first()
                .map(|line| {
                    let words = line.words().iter();
                    words
                        .map(|word| (word.text().to_owned(), word.start()))
                        .collect()
                })
                .unwrap_or_default()
        };
        for after in ["Value more", "Value !more", "Value !"] {
            let (start, both) = (lay(Alignment::Start, after), lay(Alignment::Both, after));
            let lines = |laid: &LaidOut| -> Vec<String> {
                laid.lines()
                    .iter()
                    .map(|line| line.text().to_owned())
                    .collect()
            };
            assert_eq!(lines(&both), lines(&start), "{mode:?}");
            assert_eq!(words(&both), words(&start), "{mode:?}: {after}");
        }
        let lines: Vec<String> = lay(Alignment::Both, "Value more")
            .lines()
            .iter()
            .map(|line| line.text().to_owned())
            .collect();
        assert_eq!(lines, ["Name Two\tValue ", "more"], "{mode:?}");
    }
    Ok(())
}

#[test]
fn before_word_2013_a_tab_goes_to_its_own_stop_past_the_end() -> TestResult {
    // E-tab-margin-alone-12 and -14: a tab to a start stop 18 pt into the right margin
    // and one past the edge of the page take the text after them there. The line ends at
    // the next place it may end after that text, a hypothesis until a Word render.
    let book = book()?;
    for mode in [
        CompatMode::Word2003,
        CompatMode::Word2007,
        CompatMode::Word2010,
    ] {
        let (document, style) = eleven_points_in(mode, "Liberation Sans");
        let props =
            ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(300.0))]);
        let inlines = vec![
            Inline::text("Name", style),
            Inline::tab(style),
            Inline::text("Value and more", style),
        ];
        let value_and_more = paragraph(style, props, inlines);
        fuzzing::check_lines(&book, &document, &value_and_more, 200.0)?;
        let laid = fuzzing::lay_out(&book, &document, &value_and_more, 200.0);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["Name\tValue ", "and more"], "{mode:?}");
        let value = laid
            .lines()
            .first()
            .and_then(|line| line.words().last())
            .ok_or("no value")?;
        assert_eq!((value.text(), value.start()), ("Value", 300.0), "{mode:?}");
        // A tab after the text that follows such a tab does not end the line before them,
        // where it could end, and the line ends after it. That the line keeps "Name Two"
        // rather than ending at its space is a hypothesis until a Word render.
        let props =
            ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(300.0))]);
        let inlines = vec![
            Inline::text("Name Two", style),
            Inline::tab(style),
            Inline::text("Value", style),
            Inline::tab(style),
            Inline::text("X", style),
        ];
        let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["Name Two\tValue\t", "X"], "{mode:?}");
        // A soft hyphen in the text after it is no place to end the line, a hypothesis
        // until a Word render.
        let props =
            ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(300.0))]);
        let inlines = vec![
            Inline::text("Name", style),
            Inline::tab(style),
            Inline::text("Out\u{00AD}come and more", style),
        ];
        let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 200.0);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines.len(), 2, "{mode:?}: {lines:?}");
        assert_eq!(lines.get(1), Some(&"and more"), "{mode:?}");
        // An automatic stop past the end is not taken: the tab reaches the end, and the
        // text after it goes on the next line.
        let inlines = vec![
            Inline::text("Name", style),
            Inline::tab(style),
            Inline::tab(style),
            Inline::text("Value", style),
        ];
        let props = ParagraphProps::default();
        let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 50.0);
        let name = width_of(&book, &document, style, "Name");
        assert_eq!(
            texts_and_tabs(&laid),
            [
                ("Name\t\t".to_owned(), vec![(name, 36.0), (36.0, 50.0)]),
                ("Value".to_owned(), vec![])
            ],
            "{mode:?}"
        );
    }
    Ok(())
}

#[test]
fn an_end_tab_at_the_end_of_the_line_keeps_the_text_after_it_on_the_line() -> TestResult {
    use officewright_layout::ir::TabKind;

    // `cv-en-compact.docx`: a letter page with margins of 864 twips, and an end tab at
    // 10512 twips, where the margin is. The width, computed as the page computes it,
    // comes out just below the stop; Word still ends the date at the margin.
    let width = 612.0 - 864.0 / 20.0 - 864.0 / 20.0;
    let position = 10512.0 / 20.0;
    assert!(width < position, "the case needs the rounding");
    let book = book()?;
    let (document, style) = liberation(11.0);
    let props = ParagraphProps::default().with_tabs([TabStop::default()
        .with_position(Pt(position))
        .with_kind(TabKind::End)]);
    let inlines = vec![
        Inline::text("Developer", style),
        Inline::tab(style),
        Inline::text("2022", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), width);
    let lines = laid.lines();
    assert_eq!(lines.len(), 1);
    let year = lines
        .first()
        .and_then(|line| line.words().last())
        .ok_or("no year")?;
    assert_eq!(year.text(), "2022");
    assert!((year.end() - position).abs() < 1e-6, "{}", year.end());
    // One twip further, the stop is past the end, and the year goes on the next line.
    let props = ParagraphProps::default().with_tabs([TabStop::default()
        .with_position(Pt(position + 1.0 / 20.0))
        .with_kind(TabKind::End)]);
    let inlines = vec![
        Inline::text("Developer", style),
        Inline::tab(style),
        Inline::text("2022", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), width);
    assert_eq!(laid.lines().len(), 2);
    Ok(())
}

#[test]
fn a_tab_after_text_that_ends_at_a_stop_goes_to_the_next_stop() -> TestResult {
    use officewright_layout::ir::{Indent, TabKind};

    // After an end tab, the text ends at its stop, give or take rounding: the tab after
    // it goes on to the next stop, never to the same one again. Indents and stops in
    // whole twips, as WordprocessingML has them; stops from the column's start edge.
    let book = book()?;
    let (document, style) = liberation(11.0);
    let mut cases = vec![(709, 3873)];
    cases.extend((0..=1440).step_by(13).map(|indent| (indent, 3873)));
    cases.extend((3800..=3900).map(|stop| (709, stop)));
    for (indent, stop) in cases {
        let (indent, stop) = (f64::from(indent) / 20.0, f64::from(stop) / 20.0);
        let next = stop + 100.0;
        let props = ParagraphProps::default()
            .with_indent(Indent::default().with_start(Pt(indent)))
            .with_tabs([
                TabStop::default()
                    .with_position(Pt(stop))
                    .with_kind(TabKind::End),
                TabStop::default().with_position(Pt(next)),
            ]);
        let inlines = vec![
            Inline::text("Name", style),
            Inline::tab(style),
            Inline::text("Date", style),
            Inline::tab(style),
            Inline::text("Place", style),
        ];
        let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 500.0);
        let place = laid
            .lines()
            .first()
            .and_then(|line| line.words().last())
            .ok_or("no words")?;
        assert_eq!(place.text(), "Place");
        assert!(
            (place.start() - next).abs() < 1e-6,
            "indent {indent}, stop {stop}: Place at {}",
            place.start()
        );
    }
    Ok(())
}

#[test]
fn a_line_of_text_keeps_its_height_and_an_empty_line_has_the_mark_s() -> TestResult {
    use officewright_layout::ir::BreakClear;

    let book = book()?;
    let mut document = Document::default();
    let small = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(10.0)),
    );
    let big = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(20.0)),
    );
    // Liberation Sans: usWinAscent 1854, usWinDescent 434 and an external leading of 67
    // units of 2048 a line.
    let line = |size: f64| size * 2355.0 / 2048.0;
    let laid = fuzzing::lay_out(&book, &document, &Paragraph::new(big), 200.0);
    assert_eq!(laid.lines().len(), 1);
    assert!((laid.height() - line(20.0)).abs() < 1e-9);
    // A line of text is as tall as its text, whatever the size of the paragraph mark
    // or of the run of the break that ends it, as Word lays it out: a Calibri 11 pt break
    // and mark next to 9 pt text in E-smallcaps-15's reference, a 20 pt mark under a
    // 12 pt title in contract-usds-statement-of-objectives' (#359).
    let inlines = vec![
        Inline::text("one", small),
        Inline::line_break(BreakClear::None, big),
        Inline::text("two", small),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(big, ParagraphProps::default(), inlines),
        200.0,
    );
    let heights: Vec<f64> = laid.lines().iter().map(|line| line.height()).collect();
    assert_eq!(heights.len(), 2);
    assert!((heights.first().copied().unwrap_or_default() - line(10.0)).abs() < 1e-9);
    assert!((heights.get(1).copied().unwrap_or_default() - line(10.0)).abs() < 1e-9);
    // A line break at the end makes an empty line, with the mark's height; a line with
    // only a break has the break's.
    let inlines = vec![
        Inline::text("one", small),
        Inline::line_break(BreakClear::None, small),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(big, ParagraphProps::default(), inlines),
        200.0,
    );
    let ends: Vec<&str> = laid.lines().iter().map(|line| line.end()).collect();
    assert_eq!(ends, ["break", "paragraph"]);
    let heights: Vec<f64> = laid.lines().iter().map(|line| line.height()).collect();
    assert_eq!(heights.len(), 2);
    assert!((heights.first().copied().unwrap_or_default() - line(10.0)).abs() < 1e-9);
    assert!((heights.get(1).copied().unwrap_or_default() - line(20.0)).abs() < 1e-9);
    let inlines = vec![
        Inline::line_break(BreakClear::None, big),
        Inline::text("two", small),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(small, ParagraphProps::default(), inlines),
        200.0,
    );
    let heights: Vec<f64> = laid.lines().iter().map(|line| line.height()).collect();
    assert_eq!(heights.len(), 2);
    assert!((heights.first().copied().unwrap_or_default() - line(20.0)).abs() < 1e-9);
    assert!((heights.get(1).copied().unwrap_or_default() - line(10.0)).abs() < 1e-9);
    // A page break at the end does not: the mark stays on its line.
    let inlines = vec![Inline::text("one", small), Inline::page_break(small)];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(small, ParagraphProps::default(), inlines),
        200.0,
    );
    let ends: Vec<&str> = laid.lines().iter().map(|line| line.end()).collect();
    assert_eq!(ends, ["page break"]);
    Ok(())
}

#[test]
fn hidden_text_superscripts_and_objects() -> TestResult {
    use officewright_layout::ir::{
        ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size, VerticalPosition,
    };

    let book = book()?;
    let (mut document, style) = liberation(10.0);
    let base = document.run_style(style).cloned().ok_or("no style")?;
    let hidden = document.add_run_style(base.clone().with_hidden(true));
    let superscript =
        document.add_run_style(base.clone().with_vertical(VerticalPosition::Superscript));
    // Hidden text, and the tab of a hidden run, take no room.
    let inlines = vec![
        Inline::text("seen ", style),
        Inline::text("unseen ", hidden),
        Inline::tab(hidden),
        Inline::text("seen", style),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(style, ParagraphProps::default(), inlines),
        400.0,
    );
    assert_eq!(
        laid.lines().first().map(|line| line.text()),
        Some("seen seen")
    );
    // A superscript is smaller, and the line keeps the height of its full size.
    let inlines = vec![Inline::text("x", style), Inline::text("2", superscript)];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(style, ParagraphProps::default(), inlines),
        400.0,
    );
    let line = laid.lines().first().ok_or("no line")?;
    let two = line.words().first().ok_or("no word")?;
    let full_two = width_of(&book, &document, style, "x2") - width_of(&book, &document, style, "x");
    assert!(
        ((two.end() - two.start()) - width_of(&book, &document, style, "x") - full_two * 0.65)
            .abs()
            < 1e-6
    );
    assert!((line.height() - 10.0 * 2355.0 / 2048.0).abs() < 1e-9);
    // An inline object is as wide as it is, and a tall one makes the line taller.
    let image = document.add_image(ImageData::new(ImageFormat::Png, Vec::new()));
    let object = InlineObject::new(
        ObjectContent::Picture(Picture::new(image)),
        Size::new(Pt(40.0), Pt(30.0)),
    );
    let inlines = vec![
        Inline::text("a", style),
        Inline::Object(object),
        Inline::text("b", style),
    ];
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(style, ParagraphProps::default(), inlines),
        400.0,
    );
    let line = laid.lines().first().ok_or("no line")?;
    let (Some(a), Some(b)) = (line.words().first(), line.words().get(1)) else {
        return Err("words".into());
    };
    assert!((b.start() - a.end() - 40.0).abs() < 1e-9);
    // The object sits on the baseline and alone gives the height above it: the external leading
    // of the text stands on the text (E-line-gap-object, #820).
    assert!((line.baseline() - 30.0).abs() < 1e-9, "{}", line.baseline());
    Ok(())
}

#[test]
fn a_line_cut_where_kerning_joins_two_glyphs_is_shaped_again() -> TestResult {
    let book = book()?;
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(20.0))
            .with_kern_min(Some(Pt(1.0))),
    );
    let word = "AVAVAVAVAVAVAVAVAVAV";
    let kerned = width_of(&book, &document, style, word);
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(word, style)],
        ),
        kerned / 2.0,
    );
    let first = laid.lines().first().ok_or("no line")?;
    // The first line, shaped on its own: its last glyph is not kerned against the
    // first glyph of the next line.
    let alone = width_of(&book, &document, style, first.text());
    assert!(
        (first.width() - alone).abs() < 1e-9,
        "{} against {alone}",
        first.width()
    );
    // Every line is as wide as its text shaped on its own: what was shaped again for a
    // cut keeps nothing on the lines after it.
    for line in laid.lines() {
        let alone = width_of(&book, &document, style, line.text());
        assert!(
            (line.width() - alone).abs() < 1e-9,
            "{:?}: {} against {alone}",
            line.text(),
            line.width()
        );
    }
    // Shaped on its own the line is wider than first fit measured it; it still fits,
    // ending a cluster earlier where needed.
    for line in laid.lines() {
        assert!(
            line.width() <= kerned / 2.0 + 1e-9,
            "{:?}: {}",
            line.text(),
            line.width()
        );
    }
    assert!(laid.report().is_empty());
    Ok(())
}

#[test]
fn spaces_before_a_word_too_wide_for_the_line_end_the_line() -> TestResult {
    use officewright_layout::ir::{
        ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size,
    };

    let book = book()?;
    let (mut document, style) = liberation(11.0);
    // The spaces, wider than the line, take the first line; the word, no wider than a
    // line, the next.
    let word = "Wordwordword";
    let width = width_of(&book, &document, style, word) + 1.0;
    let spaces = " ".repeat(30);
    assert!(width_of(&book, &document, style, &format!("{spaces}W")) > width);
    let text = format!("{spaces}{word}");
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(text, style)],
        ),
        width,
    );
    let texts: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(texts, [spaces.as_str(), word]);
    assert!(laid.report().is_empty(), "{:?}", laid.report());
    // An object wider than its line stays on it, reported as an object.
    let image = document.add_image(ImageData::new(ImageFormat::Png, Vec::new()));
    let picture = ObjectContent::Picture(Picture::new(image));
    let object = InlineObject::new(picture, Size::new(Pt(400.0), Pt(10.0)));
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::Object(object)],
        ),
        100.0,
    );
    let messages: Vec<&str> = laid.report().iter().map(|entry| entry.message()).collect();
    assert_eq!(
        messages,
        ["an inline object is wider than its line and reaches past its end"]
    );
    Ok(())
}

/// Checks the space between paragraphs against Word's render of `name`
/// (`E-autospacing` and `E-autospacing-nohtml`): paragraphs of one 20 pt exact line,
/// most of them Calibri 11, with automatic and explicit spacing; Word's baselines must be
/// as far apart as ours.
fn check_autospacing(name: &str, no_html: bool) -> TestResult {
    use officewright_layout::ir::{CompatFlag, DocumentSettings};

    let book = book()?;
    let word = word_lines(name)?;
    let flags = if no_html {
        vec![CompatFlag::DoNotUseHTMLParagraphAutoSpacing]
    } else {
        Vec::new()
    };
    let mut document = Document::new(DocumentSettings::default().with_compat_flags(flags));
    let mut style = |size: f64| {
        document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Calibri"))
                .with_size(Pt(size)),
        )
    };
    let (small, large) = (style(11.0), style(20.0));
    // (size, before, after, automatic before, automatic after), as make-rule-docs.py
    // writes the document.
    let cases: [(f64, f64, f64, bool, bool); 14] = [
        (11.0, 0.0, 0.0, false, false),
        (11.0, 0.0, 0.0, true, true),
        (11.0, 0.0, 0.0, false, false),
        (11.0, 0.0, 0.0, true, false),
        (11.0, 0.0, 0.0, false, false),
        (11.0, 0.0, 0.0, false, true),
        (11.0, 0.0, 0.0, false, false),
        (11.0, 0.0, 0.0, true, true),
        (11.0, 0.0, 0.0, true, true),
        (11.0, 0.0, 0.0, false, false),
        (11.0, 24.0, 24.0, true, true),
        (11.0, 0.0, 0.0, false, false),
        (20.0, 0.0, 0.0, true, true),
        (11.0, 0.0, 0.0, false, false),
    ];
    let paragraphs: Vec<(f64, Paragraph)> = cases
        .iter()
        .map(|&(size, before, after, before_auto, after_auto)| {
            let run = if size > 11.0 { large } else { small };
            let spacing = Spacing::default()
                .with_before(Pt(before))
                .with_after(Pt(after))
                .with_before_auto(before_auto)
                .with_after_auto(after_auto)
                .with_line(LineSpacing::Exact(Pt(20.0)));
            let paragraph = Paragraph::new(run)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines([Inline::text("Case", run)]);
            (size, paragraph)
        })
        .collect();
    let mut top = 0.0;
    let mut ours = Vec::new();
    for (index, (_, paragraph)) in paragraphs.iter().enumerate() {
        if let Some((_, previous)) = index.checked_sub(1).and_then(|i| paragraphs.get(i)) {
            top += fuzzing::space_between(&document, previous.props(), paragraph.props());
        }
        let laid = lay_out(&book, &document, paragraph);
        ours.push(top + laid.lines().first().map_or(0.0, |line| line.baseline()));
        top += laid.height();
    }
    // Word's baselines: the tops of the boxes `pdftotext` gives for Calibri are three
    // quarters of the size above them.
    let theirs: Vec<f64> = word
        .iter()
        .zip(&paragraphs)
        .map(|(line, (size, _))| line.top + 0.75 * size)
        .collect();
    assert_eq!(theirs.len(), ours.len(), "{name}");
    for (index, (pair, word_pair)) in ours.windows(2).zip(theirs.windows(2)).enumerate() {
        let (Some(a), Some(b), Some(c), Some(d)) = (
            pair.first(),
            pair.get(1),
            word_pair.first(),
            word_pair.get(1),
        ) else {
            continue;
        };
        assert!(
            ((b - a) - (d - c)).abs() <= GRID,
            "{name}: paragraph {} is {:.2} pt below the one before, Word's {:.2}",
            index + 1,
            b - a,
            d - c
        );
    }
    Ok(())
}

#[test]
fn automatic_spacing_is_words() -> TestResult {
    check_autospacing("E-autospacing", false)
}

#[test]
fn automatic_spacing_off_is_words() -> TestResult {
    check_autospacing("E-autospacing-nohtml", true)
}

#[test]
fn a_line_shaped_again_and_too_wide_ends_at_its_place_before() -> TestResult {
    // Kerning joins T and o across the soft hyphen, and the A and the hyphen-minus: a
    // line that ends there is wider shaped on its own. It must end at its place
    // before, after "aaa ", never inside a word or before a hyphen (UAX #14, LB21).
    let book = book()?;
    let mut document = Document::default();
    let kerned = |family: &str| {
        RunStyle::default()
            .with_fonts(RunFonts::new(family))
            .with_size(Pt(20.0))
            .with_kern_min(Some(Pt(1.0)))
    };
    let sans = document.add_run_style(kerned("Liberation Sans"));
    let carlito = document.add_run_style(kerned("Calibri"));
    for (style, text, from, to) in [
        (sans, "aaa T\u{00AD}onne", 50.0, 62.0),
        (carlito, "aaa AA-Yacht", 56.0, 68.0),
        // T and the hyphen fit kerned, not shaped on their own: the line ends at the
        // soft hyphen without one.
        (sans, "T\u{00AD}onne", 15.0, 20.0),
    ] {
        let mut lines_before = usize::MAX;
        let mut width = from;
        while width < to {
            let paragraph = Paragraph::new(style).with_inlines([Inline::text(text, style)]);
            fuzzing::check_lines(&book, &document, &paragraph, width)
                .map_err(|problem| format!("{text:?} in {width} pt: {problem}"))?;
            let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
            let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
            // Every character fits a line of its own: nothing overflows.
            let overflows = laid
                .report()
                .iter()
                .filter(|entry| entry.kind() == officewright_layout::ReportKind::Overflow)
                .count();
            assert_eq!(overflows, 0, "{text:?} in {width} pt: {lines:?}");
            // A wider column never takes more lines.
            assert!(
                lines.len() <= lines_before,
                "{text:?} in {width} pt: {lines:?}"
            );
            lines_before = lines.len();
            // A line without a drawn hyphen (which the dump writes after its soft hyphen)
            // is as wide as its text shaped on its own.
            let drawn_hyphen = |line: &&fuzzing::Line| line.text().ends_with("\u{00AD}-");
            for line in laid.lines().iter().filter(|line| !drawn_hyphen(line)) {
                let alone = width_of(&book, &document, style, line.text());
                assert!(
                    (line.width() - alone).abs() < 1e-9,
                    "{text:?} in {width} pt: {:?} is {}, alone {alone}",
                    line.text(),
                    line.width()
                );
            }
            for line in lines.iter().skip(1) {
                assert!(
                    !line.starts_with(['-', '\u{00AD}']),
                    "{text:?} in {width} pt: {lines:?}"
                );
            }
            // Where the second word is cut, it is at its soft hyphen or hyphen.
            let first = lines.first().filter(|line| line.len() > "aaa ".len());
            if let Some(first) = first.filter(|_| text.starts_with("aaa")) {
                assert!(first.ends_with('-'), "{text:?} in {width} pt: {lines:?}");
            }
            width += 0.1;
        }
    }
    Ok(())
}

#[test]
fn spaces_before_a_line_break_hang() -> TestResult {
    // Word's form-gsa-pacs-series-form: a right-aligned "Identity Management Division "
    // and a line break end at the margin, like the lines without a space.
    use officewright_layout::ir::{Alignment, BreakClear};

    let book = book()?;
    let (document, style) = liberation(11.0);
    let right = ParagraphProps::default().with_alignment(Alignment::End);
    let ends: Vec<f64> = ["word ", "word"]
        .iter()
        .map(|text| {
            let inlines = vec![
                Inline::text(*text, style),
                Inline::line_break(BreakClear::None, style),
                Inline::text("next", style),
            ];
            let laid = fuzzing::lay_out(
                &book,
                &document,
                &paragraph(style, right.clone(), inlines),
                200.0,
            );
            laid.lines()
                .first()
                .and_then(|line| line.words().first())
                .map_or(0.0, |word| word.end())
        })
        .collect();
    assert_eq!(ends, [200.0, 200.0]);
    Ok(())
}

#[test]
fn justification_widens_only_the_spaces_after_the_last_tab() -> TestResult {
    use officewright_layout::ir::Alignment;

    let book = book()?;
    let (document, style) = liberation(11.0);
    let props = ParagraphProps::default()
        .with_alignment(Alignment::Both)
        .with_tabs([TabStop::default().with_position(Pt(60.0))]);
    let inlines = vec![
        Inline::text("a b", style),
        Inline::tab(style),
        Inline::text(SENTENCE, style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 300.0);
    let first = laid.lines().first().ok_or("no line")?;
    let words = first.words();
    let (Some(a), Some(b), Some(after)) = (words.first(), words.get(1), words.get(2)) else {
        return Err("words".into());
    };
    // Before the tab the space keeps its width, and the text after the tab starts at
    // its stop; after the tab the line is justified to its end.
    let space = space_width(&book, &document, style);
    assert!((b.start() - a.end() - space).abs() < 1e-9);
    assert!((after.start() - 60.0).abs() < 1e-9, "{}", after.start());
    assert!((first.width() - 300.0).abs() < 1e-6);
    Ok(())
}

#[test]
fn a_line_separator_in_text_ends_the_line() -> TestResult {
    let book = book()?;
    let (document, style) = liberation(11.0);
    let laid = fuzzing::lay_out(
        &book,
        &document,
        &paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text("one\u{2028}two", style)],
        ),
        300.0,
    );
    let ends: Vec<&str> = laid.lines().iter().map(|line| line.end()).collect();
    assert_eq!(ends, ["break", "paragraph"]);
    Ok(())
}

#[test]
fn the_width_ends_where_the_text_after_an_end_tab_does() -> TestResult {
    use officewright_layout::ir::TabKind;

    let book = book()?;
    let (document, style) = liberation(11.0);
    let props = ParagraphProps::default().with_tabs([TabStop::default()
        .with_position(Pt(200.0))
        .with_kind(TabKind::End)]);
    let inlines = vec![
        Inline::text("Total", style),
        Inline::tab(style),
        Inline::text("9      ", style),
    ];
    let laid = fuzzing::lay_out(&book, &document, &paragraph(style, props, inlines), 400.0);
    let line = laid.lines().first().ok_or("no line")?;
    let nine = line.words().get(1).ok_or("no 9")?;
    assert!(
        (line.width() - nine.end()).abs() < 1e-9,
        "{} against {}",
        line.width(),
        nine.end()
    );
    Ok(())
}

#[test]
fn every_line_breaking_keeps_what_pagination_relies_on() -> TestResult {
    let book = book()?;
    // The input the reviewer of #152 found for the fuzz target: Calibri 11, "ab", a soft
    // hyphen and "cd" in a column 1 pt wide.
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    let paragraph = Paragraph::new(style).with_inlines([
        Inline::text("ab", style),
        Inline::soft_hyphen(style),
        Inline::text("cd", style),
    ]);
    for width in [1.0, 4.0, 5.0, 9.0, 13.0, 20.0] {
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("{width} pt: {problem}"))?;
    }
    // Paragraphs of every ingredient, in columns of every width.
    for seed in 0..1000 {
        let mut document = Document::default();
        let (paragraph, width) = random_paragraph(seed, &mut document);
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("seed {seed}, {width} pt: {problem}"))?;
    }
    Ok(())
}

#[test]
fn spaces_before_an_object_of_no_width_hang_and_no_room_is_no_room() -> TestResult {
    use officewright_layout::ir::{
        Alignment, ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size,
    };

    let book = book()?;
    let (mut document, style) = liberation(11.0);
    let image = document.add_image(ImageData::new(ImageFormat::Png, Vec::new()));
    let object = || {
        let picture = ObjectContent::Picture(Picture::new(image));
        Inline::Object(InlineObject::new(picture, Size::new(Pt(0.0), Pt(10.0))))
    };
    let right = ParagraphProps::default().with_alignment(Alignment::End);
    let inlines = vec![Inline::text("word ", style), object()];
    let with_object = paragraph(style, right, inlines);
    fuzzing::check_lines(&book, &document, &with_object, 25.0)?;
    let laid = fuzzing::lay_out(&book, &document, &with_object, 200.0);
    let end = laid
        .lines()
        .first()
        .and_then(|line| line.words().first())
        .map(|word| word.end());
    assert_eq!(end, Some(200.0));
    // Indents wider than the column leave no room: the spaces of a line still share it.
    let props = ParagraphProps::default().with_indent(Indent::default().with_start(Pt(40.0)));
    let indented = paragraph(style, props, vec![Inline::text("    abc", style)]);
    fuzzing::check_lines(&book, &document, &indented, 20.0)?;
    let laid = fuzzing::lay_out(&book, &document, &indented, 20.0);
    assert_eq!(laid.lines().first().map(|line| line.text()), Some("    "));
    Ok(())
}

#[test]
fn a_hyphen_that_does_not_fit_after_shaping_again_is_dropped_before_giving_up() -> TestResult {
    // Kerned, "f" and the hyphen fit; shaped on its own, "f" is wider and the hyphen
    // no longer fits. The line ends at the soft hyphen without one, and nothing is
    // reported as overflowing: "f" alone is 7.78 pt.
    let book = book()?;
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(28.0))
            .with_kern_min(Some(Pt(1.0))),
    );
    let paragraph = Paragraph::new(style).with_inlines([Inline::text("f\u{00AD}fi", style)]);
    let mut width = 16.5;
    while width < 17.2 {
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("{width} pt: {problem}"))?;
        let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert!(
            laid.report().is_empty(),
            "{width} pt: {lines:?} {:?}",
            laid.report()
        );
        for line in laid.lines() {
            assert!(line.width() <= width + 1e-9, "{width} pt: {lines:?}");
        }
        width += 0.05;
    }
    Ok(())
}

/// A document whose text is in Liberation Sans 10 pt with `spacing` after each
/// character, and that style.
fn spaced_out(spacing: f64) -> (Document, RunStyleId) {
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(10.0))
            .with_letter_spacing(Pt(spacing)),
    );
    (document, style)
}

#[test]
fn breaking_lines_ends_when_a_dropped_hyphen_does_not_help() -> TestResult {
    // The line ending at the soft hyphen does not fit with its hyphen nor without it
    // (the tab before it starts past the end); first fit offers the hyphen again. The
    // breaker must not go back and forth between the two.
    let book = book()?;
    let (document, style) = spaced_out(-2.0);
    for (opening, width) in [
        ("( ".to_owned(), 1.44),
        (format!("({}", " ".repeat(120)), 94.10),
    ] {
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::text(opening, style),
            Inline::tab(style),
            Inline::text("\u{00AD}WW", style),
        ]);
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("{width} pt: {problem}"))?;
    }
    Ok(())
}

#[test]
fn a_soft_hyphen_takes_no_room_however_the_text_is_spaced() -> TestResult {
    let book = book()?;
    // Spaced out by 3 pt: no line starts with the soft hyphen, wherever the line ends.
    let (document, style) = spaced_out(3.0);
    let paragraph = Paragraph::new(style).with_inlines([Inline::text("ab\u{00AD}cd", style)]);
    let mut width = 17.0;
    while width < 20.2 {
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("{width} pt: {problem}"))?;
        width += 0.05;
    }
    // Drawn as measured: on one line, the glyphs end where the line does.
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 200.0);
    let line = laid.lines().first().ok_or("no line")?;
    let end = line.words().last().map_or(0.0, |word| word.end());
    assert!(
        (end - line.width()).abs() < 1e-9,
        "{end} against {}",
        line.width()
    );
    // Condensed by 2 pt: "xx " and "ab-cd" fit on lines of their own; the soft hyphen
    // takes no room to end the first line at.
    let (document, style) = spaced_out(-2.0);
    let paragraph = Paragraph::new(style).with_inlines([Inline::text("xx ab\u{00AD}cd", style)]);
    let mut width = 13.95;
    while width < 15.2 {
        let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
        let lines: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
        assert_eq!(lines, ["xx ", "ab\u{00AD}cd"], "{width} pt");
        width += 0.05;
    }
    Ok(())
}

#[test]
fn a_tab_past_the_end_with_nowhere_to_end_before_it_hangs() -> TestResult {
    // No line may end after "(" and its space (UAX #14), so the tab that starts past the
    // end stays on the line and hangs, like the space.
    let book = book()?;
    let (document, style) = liberation(10.0);
    let paragraph = Paragraph::new(style).with_inlines([
        Inline::text("( ", style),
        Inline::tab(style),
        Inline::text("abc", style),
    ]);
    let mut width = 4.0;
    while width < 6.2 {
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("{width} pt: {problem}"))?;
        let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
        let first = laid.lines().first().ok_or("no line")?;
        assert_eq!(first.text(), "( \t", "{width} pt");
        width += 0.1;
    }
    Ok(())
}

#[test]
fn every_tab_past_the_end_hangs_and_condensed_text_never_moves_back() -> TestResult {
    use officewright_layout::ir::{Alignment, TabKind};

    let book = book()?;
    let (mut document, style) = liberation(10.0);
    // Two tabs after "(" and its space: both hang, with text after them or not.
    for after in ["", "abc"] {
        let mut inlines = vec![
            Inline::text("( ", style),
            Inline::tab(style),
            Inline::tab(style),
        ];
        if !after.is_empty() {
            inlines.push(Inline::text(after, style));
        }
        let paragraph = Paragraph::new(style).with_inlines(inlines);
        for width in [4.0, 5.0, 6.0] {
            fuzzing::check_lines(&book, &document, &paragraph, width)
                .map_err(|problem| format!("{after:?} in {width} pt: {problem}"))?;
            let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
            let first = laid.lines().first().ok_or("no line")?;
            assert!(
                first.text().starts_with("( \t\t"),
                "{:?} in {width} pt",
                first.text()
            );
        }
    }
    // Condensed past their width, characters after an end tab take no room, so the line
    // ends where first fit measured it.
    let condensed = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(10.0))
            .with_letter_spacing(Pt(-6.0)),
    );
    let end_tab = ParagraphProps::default().with_tabs([TabStop::default()
        .with_position(Pt(50.0))
        .with_kind(TabKind::End)]);
    let paragraph = Paragraph::new(style)
        .with_props(end_tab.clone())
        .with_inlines([
            Inline::tab(style),
            Inline::text("W", style),
            Inline::text("iii", condensed),
        ]);
    let mut width = 50.0;
    while width < 60.0 {
        fuzzing::check_lines(&book, &document, &paragraph, width)
            .map_err(|problem| format!("condensed in {width} pt: {problem}"))?;
        width += 0.05;
    }
    // Drawn as measured: condensed glyphs end where the line does.
    let paragraph = Paragraph::new(style).with_inlines([Inline::text("iiW", condensed)]);
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 100.0);
    let line = laid.lines().first().ok_or("no line")?;
    let end = line.words().last().map_or(0.0, |word| word.end());
    assert!(
        (end - line.width()).abs() < 1e-9,
        "{end} against {}",
        line.width()
    );
    // A tab that hangs after the text of an end tab, here "(" that is wider than the
    // room before the stop, held to the first tab by a word joiner so that no line may
    // end before the second: the line ends where that text does, so aligned at the end
    // it reaches the edge and no further.
    let near_stop = ParagraphProps::default()
        .with_alignment(Alignment::End)
        .with_tabs([TabStop::default()
            .with_position(Pt(8.0))
            .with_kind(TabKind::End)]);
    let paragraph = Paragraph::new(style).with_props(near_stop).with_inlines([
        Inline::text("x", style),
        Inline::tab(style),
        Inline::text("\u{2060}(    ", style),
        Inline::tab(style),
        Inline::text("y", style),
    ]);
    fuzzing::check_lines(&book, &document, &paragraph, 17.0)?;
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 17.0);
    let first = laid.lines().first().ok_or("no line")?;
    let end = first
        .words()
        .iter()
        .map(|word| word.end())
        .fold(0.0, f64::max);
    assert!(
        (end - 17.0).abs() < 1e-9,
        "{:?} ends at {end}",
        first.text()
    );
    // Justified, a line that ends in a hanging tab still fills the column: its last tab
    // that does not hang is where the stretching starts (here, there is none). The word
    // joiner keeps the line from ending at the space, which it widens.
    let justified = ParagraphProps::default().with_alignment(Alignment::Both);
    let paragraph = Paragraph::new(style).with_props(justified).with_inlines([
        Inline::text("one \u{2060}two(      ", style),
        Inline::tab(style),
        Inline::text("next", style),
    ]);
    let width = 50.0;
    fuzzing::check_lines(&book, &document, &paragraph, width)?;
    let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
    let first = laid.lines().first().ok_or("no line")?;
    assert!(first.text().ends_with('\t'), "{:?}", first.text());
    assert!((first.width() - width).abs() < 1e-9, "{}", first.width());
    // The same with other texts and widths, aligned at the start and at the end.
    for alignment in [Alignment::Start, Alignment::End] {
        let props = end_tab.clone().with_alignment(alignment);
        let mut width = 8.0;
        while width < 60.0 {
            for text in ["a b", "ab ", "Wa  ", "( "] {
                let paragraph = Paragraph::new(style)
                    .with_props(props.clone())
                    .with_inlines([
                        Inline::text("x", style),
                        Inline::tab(style),
                        Inline::text(text, style),
                        Inline::tab(style),
                        Inline::text("y", style),
                    ]);
                fuzzing::check_lines(&book, &document, &paragraph, width)
                    .map_err(|problem| format!("{text:?} {alignment:?} {width} pt: {problem}"))?;
            }
            width += 0.5;
        }
    }
    Ok(())
}

#[test]
fn the_hyphen_at_a_soft_hyphen_is_measured_as_it_is_drawn() -> TestResult {
    use officewright_layout::ir::Alignment;

    // Condensed by 6 pt, the hyphen takes no room, as every other character: aligned at
    // the end, no line reaches past the edge, the one with the hyphen included, and no
    // line is less than nothing wide.
    let book = book()?;
    let (document, style) = spaced_out(-6.0);
    let right = ParagraphProps::default().with_alignment(Alignment::End);
    let paragraph = Paragraph::new(style)
        .with_props(right.clone())
        .with_inlines([Inline::text("WWWW\u{00AD}WWWW", style)]);
    fuzzing::check_lines(&book, &document, &paragraph, 8.0)?;
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 8.0);
    assert!(laid.lines().iter().any(|line| line.text().ends_with('-')));
    for line in laid.lines() {
        let end = line
            .words()
            .iter()
            .map(|word| word.end())
            .fold(0.0, f64::max);
        assert!(end <= 8.0 + 1e-9, "{:?} ends at {end}", line.text());
    }
    let paragraph = Paragraph::new(style)
        .with_props(right)
        .with_inlines([Inline::soft_hyphen(style), Inline::text("WWWWWWWW", style)]);
    fuzzing::check_lines(&book, &document, &paragraph, 10.0)?;
    // Spaced out by 3 pt, the hyphen takes its spacing too: "ab-" is 23.45 pt wide,
    // too wide for 22 pt, so the line ends at the soft hyphen without one.
    let (document, style) = spaced_out(3.0);
    let paragraph = Paragraph::new(style).with_inlines([Inline::text("ab\u{00AD}cd", style)]);
    fuzzing::check_lines(&book, &document, &paragraph, 22.0)?;
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 22.0);
    let first = laid.lines().first().ok_or("no line")?;
    assert_eq!(first.text(), "ab\u{00AD}");
    // With room for it, the line ends with the hyphen, as wide as its last word reaches.
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 24.0);
    let first = laid.lines().first().ok_or("no line")?;
    assert_eq!(first.text(), "ab\u{00AD}-");
    let end = first
        .words()
        .iter()
        .map(|word| word.end())
        .fold(0.0, f64::max);
    assert!(
        (end - first.width()).abs() < 1e-9,
        "{end} against {}",
        first.width()
    );
    Ok(())
}

#[test]
fn characters_condensed_to_nothing_after_a_space_stay_before_the_hyphen() -> TestResult {
    use officewright_layout::ir::Alignment;

    // "ii" condensed to no width after "W " and before a soft hyphen (issue #181): they
    // are drawn where the line's content ends, before the hyphen, and never past the
    // edge; the space before them does not hang.
    let book = book()?;
    let (mut document, style) = liberation(10.0);
    let space = space_width(&book, &document, style);
    let w = width_of(&book, &document, style, "W");
    for spacing in [-6.0, -3.0] {
        let condensed = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Liberation Sans"))
                .with_size(Pt(10.0))
                .with_letter_spacing(Pt(spacing)),
        );
        for alignment in [Alignment::Start, Alignment::End] {
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_alignment(alignment))
                .with_inlines([
                    Inline::text("W ", style),
                    Inline::text("ii\u{00AD}", condensed),
                    Inline::text("WW", style),
                ]);
            fuzzing::check_lines(&book, &document, &paragraph, 20.0)?;
            let laid = fuzzing::lay_out(&book, &document, &paragraph, 20.0);
            let first = laid.lines().first().ok_or("no line")?;
            assert_eq!(first.text(), "W ii\u{00AD}-", "{spacing} pt {alignment:?}");
            assert!(
                first.width() > w + space - 1e-9,
                "{spacing} pt {alignment:?}: {} wide",
                first.width()
            );
            // Where the line's content ends: at its width from the start, or at the edge.
            let content_end = match alignment {
                Alignment::End => 20.0,
                _ => first.width(),
            };
            for word in first.words() {
                assert!(
                    word.end() <= content_end + 1e-9,
                    "{spacing} pt {alignment:?}: {:?} ends at {} past {content_end}",
                    word.text(),
                    word.end()
                );
            }
            // In every column from one W wide, before a soft hyphen or a space: no line
            // is wider than its column or starts with a space (the condensed characters
            // that do not fit after "W " go on the next line), and nothing is drawn past
            // where its content ends, nor before the line's start.
            for after in ["\u{00AD}", " "] {
                let paragraph = Paragraph::new(style)
                    .with_props(ParagraphProps::default().with_alignment(alignment))
                    .with_inlines([
                        Inline::text("W ", style),
                        Inline::text(format!("ii{after}"), condensed),
                        Inline::text("WW", style),
                    ]);
                let mut width = w + 0.01;
                while width < 25.0 {
                    let at = format!("{spacing} pt {alignment:?} {after:?} in {width} pt");
                    fuzzing::check_lines(&book, &document, &paragraph, width)
                        .map_err(|problem| format!("{at}: {problem}"))?;
                    let laid = fuzzing::lay_out(&book, &document, &paragraph, width);
                    for (index, line) in laid.lines().iter().enumerate() {
                        // A line ends after a space, never before it.
                        assert!(
                            index == 0 || !line.text().starts_with(' '),
                            "{at}: line {index} is {:?}",
                            line.text()
                        );
                        let content_end = match alignment {
                            Alignment::End => width,
                            _ => line.width(),
                        };
                        for word in line.words() {
                            assert!(
                                word.end() <= content_end + 1e-9 && word.start() >= -1e-9,
                                "{at}: {:?} of {:?} at {}..{}",
                                word.text(),
                                line.text(),
                                word.start(),
                                word.end()
                            );
                        }
                    }
                    width += 0.1;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_cluster_is_as_wide_as_all_its_glyphs() -> TestResult {
    // Carlito has no combining acute: "q" and the missing-glyph box Carlito draws for the
    // accent make one cluster of two glyphs, each with an advance of its own. With no
    // other font in the book, nothing else draws the accent.
    let path = common::repository().join("tests/fonts/carlito/Carlito-Regular.ttf");
    let mut book = FontBook::new();
    book.add_file(&path)?;
    let face = officewright_font::FontFace::from_bytes(std::fs::read(&path)?, 0)?;
    let text = "q\u{0301}";
    let shaped = fuzzing::shape(&face, text, &fuzzing::Settings::new());
    let glyphs = shaped.glyphs();
    assert_eq!(glyphs.len(), 2);
    assert!(
        glyphs
            .iter()
            .all(|glyph| glyph.cluster() == 0 && glyph.x_advance() > 0)
    );
    let advance: i32 = glyphs.iter().map(|glyph| glyph.x_advance()).sum();
    let (document, style) = calibri(10.0);
    let width = width_of(&book, &document, style, text);
    let expected = f64::from(advance) * 10.0 / f64::from(face.units_per_em());
    assert!((width - expected).abs() < 1e-6, "{width} for {expected}");
    Ok(())
}

/// A paragraph of `text` that is the first item of a list whose label is `label` (no
/// numbers in it) with `alignment` and `suffix`, indented 36 pt with a hanging indent of
/// 18 pt, in Liberation Sans 10 pt.
fn list_item(
    label: &str,
    (alignment, suffix): (
        officewright_layout::ir::LevelAlignment,
        officewright_layout::ir::Suffix,
    ),
    props: ParagraphProps,
    text: &str,
) -> (Document, Paragraph) {
    use officewright_layout::ir::{Level, LevelTextPart, ListDefinition, ListInstance, ListItem};

    let (mut document, style) = liberation(10.0);
    let level = Level::default()
        .with_text([LevelTextPart::Literal(label.into())])
        .with_alignment(alignment)
        .with_suffix(suffix);
    let list = document.add_list(ListDefinition::default().with_levels([level]));
    let instance = document.add_list_instance(ListInstance::new(list));
    let props = props.with_indent(
        Indent::default()
            .with_start(Pt(36.0))
            .with_first_line(Pt(-18.0)),
    );
    let paragraph = Paragraph::new(style)
        .with_props(props)
        .with_list(Some(ListItem::new(instance, 0, style)))
        .with_inlines([Inline::text(text, style)]);
    (document, paragraph)
}

#[test]
fn list_items_keep_what_line_breaking_promises_whatever_their_label() -> TestResult {
    use officewright_layout::ir::{LevelAlignment, Suffix};

    // A label at the centre or the end moves the first line's start back: the checks the
    // fuzz targets run take that room into account.
    let book = book()?;
    for alignment in [
        LevelAlignment::Start,
        LevelAlignment::Center,
        LevelAlignment::End,
    ] {
        for suffix in [Suffix::Tab, Suffix::Space, Suffix::Nothing] {
            // Also a label wider than the line, which wraps: the first line moves back by
            // the whole label, not only by the part of it that it holds.
            for label in ["Article 12.".to_owned(), "ab ".repeat(80)] {
                let (document, paragraph) = list_item(
                    &label,
                    (alignment, suffix),
                    ParagraphProps::default(),
                    SENTENCE,
                );
                fuzzing::check_lines(&book, &document, &paragraph, 200.0).map_err(|problem| {
                    format!("{alignment:?} {suffix:?} {}: {problem}", label.len())
                })?;
            }
        }
    }
    Ok(())
}

#[test]
fn a_list_label_stands_at_the_first_line_s_start_as_its_level_aligns_it() -> TestResult {
    use officewright_layout::ir::{LevelAlignment, Suffix};

    // Design 7.3: the label stands with its alignment at the first line's start, 18 pt;
    // a tab after it goes to the text's indent, 36 pt, where every hanging indent puts a
    // stop.
    let book = book()?;
    let width_of_label = {
        let (document, style) = liberation(10.0);
        width_of(&book, &document, style, "1.")
    };
    for (alignment, start) in [
        (LevelAlignment::Start, 18.0),
        (LevelAlignment::Center, 18.0 - width_of_label / 2.0),
        (LevelAlignment::End, 18.0 - width_of_label),
    ] {
        let (document, paragraph) = list_item(
            "1.",
            (alignment, Suffix::Tab),
            ParagraphProps::default(),
            "text",
        );
        let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
        let line = laid.lines().first().ok_or("no line")?;
        assert_eq!(line.text(), "1.\ttext", "{alignment:?}");
        let words: Vec<(f64, f64)> = line.words().iter().map(|w| (w.start(), w.end())).collect();
        assert!(
            (words[0].0 - start).abs() < 1e-6,
            "{alignment:?}: {words:?}"
        );
        assert!((words[1].0 - 36.0).abs() < 1e-6, "{alignment:?}: {words:?}");
    }
    // Aligned at the end, the label's own text ends at the first line's start, and the
    // space after it follows.
    let (document, paragraph) = list_item(
        "1.",
        (LevelAlignment::End, Suffix::Space),
        ParagraphProps::default(),
        "text",
    );
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
    let line = laid.lines().first().ok_or("no line")?;
    let words: Vec<(f64, f64)> = line.words().iter().map(|w| (w.start(), w.end())).collect();
    let (document, style) = liberation(10.0);
    let space = space_width(&book, &document, style);
    assert!((words[0].1 - 18.0).abs() < 1e-6, "{words:?}");
    assert!((words[1].0 - (18.0 + space)).abs() < 1e-6, "{words:?}");
    // The label moves only the first line: the next ones start at the text's indent.
    let (document, paragraph) = list_item(
        "1.",
        (LevelAlignment::End, Suffix::Tab),
        ParagraphProps::default(),
        SENTENCE,
    );
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 200.0);
    let second = laid.lines().get(1).ok_or("one line")?;
    let word = second.words().first().ok_or("no word")?;
    assert!((word.start() - 36.0).abs() < 1e-6, "{:?}", second.words());
    // A label wider than the room before the text's indent: the tab goes on to the next
    // default stop, 36 pt apart, here at 72 pt.
    let (document, paragraph) = list_item(
        "Article 1.",
        (LevelAlignment::Start, Suffix::Tab),
        ParagraphProps::default(),
        "text",
    );
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
    let line = laid.lines().first().ok_or("no line")?;
    let text = line.words().last().ok_or("no word")?;
    assert!((text.start() - 72.0).abs() < 1e-6, "{:?}", line.words());
    // A space after the label, or nothing: then label and text make one word.
    let (document, style) = liberation(10.0);
    let label = width_of(&book, &document, style, "1.");
    let space = space_width(&book, &document, style);
    let joined = width_of(&book, &document, style, "1.text");
    let (document, paragraph) = list_item(
        "1.",
        (LevelAlignment::Start, Suffix::Space),
        ParagraphProps::default(),
        "text",
    );
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
    let line = laid.lines().first().ok_or("no line")?;
    let last = line.words().last().ok_or("no word")?;
    assert!(
        (last.start() - (18.0 + label + space)).abs() < 1e-6,
        "{:?}",
        line.words()
    );
    let (document, paragraph) = list_item(
        "1.",
        (LevelAlignment::Start, Suffix::Nothing),
        ParagraphProps::default(),
        "text",
    );
    let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
    let line = laid.lines().first().ok_or("no line")?;
    let word = line.words().first().ok_or("no word")?;
    assert_eq!(word.text(), "1.text");
    assert!(
        (word.start() - 18.0).abs() < 1e-6 && (word.end() - (18.0 + joined)).abs() < 1e-6,
        "{word:?}"
    );
    Ok(())
}

#[test]
fn the_spaces_of_a_list_label_never_narrow() -> TestResult {
    use officewright_layout::ir::{
        Alignment, CompatMode, DocumentSettings, Level, LevelAlignment, LevelTextPart,
        ListDefinition, ListInstance, ListItem, Suffix,
    };

    // A label of three spaces before text of two, in Word 2013's mode: a justified line
    // may reach past its end by a quarter of the two spaces of its text, not of the five.
    let book = book()?;
    let laid = |alignment: Alignment, width: f64| {
        let mut document =
            Document::new(DocumentSettings::default().with_compat_mode(CompatMode::Word2013));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Liberation Sans"))
                .with_size(Pt(10.0)),
        );
        let level = Level::default()
            .with_text([LevelTextPart::Literal("A A A A".into())])
            .with_alignment(LevelAlignment::Start)
            .with_suffix(Suffix::Nothing);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let paragraph = Paragraph::new(style)
            .with_props(ParagraphProps::default().with_alignment(alignment))
            .with_list(Some(ListItem::new(instance, 0, style)))
            .with_inlines([Inline::text("AA AA AA", style)]);
        fuzzing::lay_out(&book, &document, &paragraph, width)
    };
    // Where the line ends at its spaces' width.
    let natural = laid(Alignment::Start, 400.0);
    let end = natural
        .lines()
        .first()
        .ok_or("no line")?
        .words()
        .iter()
        .map(|word| word.end())
        .fold(0.0, f64::max);
    // Liberation Sans's space at 10 pt is 2.78 pt: a quarter of the text's two is 1.39 pt,
    // of all five 3.47 pt.
    assert_eq!(laid(Alignment::Both, end - 1.0).lines().len(), 1);
    assert_eq!(laid(Alignment::Both, end - 2.0).lines().len(), 2);
    Ok(())
}

#[test]
fn a_justified_line_holds_the_next_word_where_word_narrows_its_spaces() -> TestResult {
    use officewright_layout::ir::Alignment;

    // `E-justify-narrow`: each case is a justified paragraph of Liberation Sans 11 pt whose
    // first line holds the word after it only with its spaces narrowed, by 5 to 40 %, and
    // with 4 to 70 % of the word past the margin. Word's first line, and its second, give
    // the paragraph's text; ours must end where Word's does: in mode 15 Word holds the word
    // in 9 of the 21 cases, in modes 11, 12 and 14 in none.
    let book = book()?;
    for (name, mode, held) in [
        ("E-justify-narrow", CompatMode::Word2013, 9),
        ("E-justify-narrow-14", CompatMode::Word2010, 0),
        ("E-justify-narrow-12", CompatMode::Word2007, 0),
        ("E-justify-narrow-11", CompatMode::Word2003, 0),
    ] {
        let (document, style) = eleven_points_in(mode, "Liberation Sans");
        let lines = word_lines(name)?;
        let (mut cases, mut holding) = (0, 0);
        for (index, label) in lines.iter().enumerate() {
            if !label.text.starts_with("Case ") {
                continue;
            }
            let first = lines.get(index + 1).ok_or("no first line")?;
            let second = lines.get(index + 2).ok_or("no second line")?;
            let text = format!("{} {}", first.text, second.text);
            let paragraph = paragraph(
                style,
                aligned(Alignment::Both),
                vec![Inline::text(text, style)],
            );
            let laid = lay_out(&book, &document, &paragraph);
            let ours = laid.lines().first().ok_or("no line")?.text().trim_end();
            assert_eq!(ours, first.text, "{name}, {}", label.text);
            cases += 1;
            if second.text.starts_with("and the second line") {
                holding += 1;
            }
        }
        assert_eq!((cases, holding), (21, held), "{name}");
    }
    Ok(())
}

#[test]
fn a_list_label_is_never_stretched() -> TestResult {
    use officewright_layout::ir::{Alignment, LevelAlignment, Suffix};

    // Justified, the spaces of the text widen; those of the label do not (design 7.3).
    let book = book()?;
    let laid = |alignment: Alignment| -> TestResult<fuzzing::LaidOut> {
        let props = ParagraphProps::default().with_alignment(alignment);
        let (document, paragraph) = list_item(
            "Art. 1",
            (LevelAlignment::Start, Suffix::Space),
            props,
            SENTENCE,
        );
        Ok(fuzzing::lay_out(&book, &document, &paragraph, 200.0))
    };
    let (justified, plain) = (laid(Alignment::Both)?, laid(Alignment::Start)?);
    let first = |laid: &fuzzing::LaidOut| -> TestResult<Vec<(String, f64)>> {
        let line = laid.lines().first().ok_or("no line")?;
        Ok(line
            .words()
            .iter()
            .map(|word| (word.text().to_owned(), word.start()))
            .collect())
    };
    let (justified_words, plain_words) = (first(&justified)?, first(&plain)?);
    assert!(plain_words.len() > 4, "{plain_words:?}");
    // "Art." and "1" stand where they stand without justification, and so does the first
    // word of the text after the label's space; the words after it moved.
    assert_eq!(justified_words[..3], plain_words[..3]);
    assert!(
        justified_words[3].1 > plain_words[3].1 + 1e-6,
        "{justified_words:?}"
    );
    let line = justified.lines().first().ok_or("no line")?;
    assert!(
        (line.width() - (200.0 - 18.0)).abs() < 1e-6,
        "{}",
        line.width()
    );
    Ok(())
}

#[test]
fn a_list_label_larger_than_its_text_raises_the_line_by_its_ascent_only() -> TestResult {
    use officewright_layout::ir::{
        Level, LevelTextPart, ListDefinition, ListInstance, ListItem, Suffix,
    };

    // Word's reference of `E-list-label-height` (#309): a 20 pt label "1." on Calibri 11 pt
    // text, with an 11 pt and with a 20 pt paragraph mark. The line is as tall as the
    // label's ascent and the text's descent: as far as the top of its label is from the
    // top of the next item's, which has the same label.
    let book = book()?;
    let word = word_lines("E-list-label-height")?;
    let top = |case: &str| -> TestResult<f64> {
        Ok(word
            .iter()
            .find(|line| line.text.contains(case))
            .ok_or("no such line")?
            .top)
    };
    let pitches = [
        top("Case 02")? - top("Case 01")?,
        top("Case 03")? - top("Case 02")?,
    ];
    let (mut document, text) = calibri(11.0);
    let large = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(20.0))
            .with_size_complex_script(Pt(20.0)),
    );
    let level = Level::default()
        .with_text([LevelTextPart::Literal("1.".into())])
        .with_suffix(Suffix::Tab);
    let list = document.add_list(ListDefinition::default().with_levels([level]));
    let instance = document.add_list_instance(ListInstance::new(list));
    let props = ParagraphProps::default().with_indent(
        Indent::default()
            .with_start(Pt(36.0))
            .with_first_line(Pt(-18.0)),
    );
    for ((mark, case), pitch) in [(text, "Case 01"), (large, "Case 02")]
        .into_iter()
        .zip(pitches)
    {
        let item = Paragraph::new(mark)
            .with_props(props.clone())
            .with_list(Some(ListItem::new(instance, 0, large)))
            .with_inlines([Inline::text(format!("{case}: a label of 20 pt"), text)]);
        let laid = lay_out(&book, &document, &item);
        let height = laid.lines().first().ok_or("no line")?.height();
        assert!(
            (height - pitch).abs() <= GRID,
            "{case}: {height} pt, Word's {pitch} pt"
        );
    }
    // A label alone on a line, "Article 12." in 20 pt and a space, the word after it too
    // wide to follow it in 130 pt and going to the next line: the line keeps the paragraph
    // mark's descent too, as a line without text does (a hypothesis until a Word render).
    let level = Level::default()
        .with_text([LevelTextPart::Literal("Article 12.".into())])
        .with_suffix(Suffix::Space);
    let list = document.add_list(ListDefinition::default().with_levels([level]));
    let instance = document.add_list_instance(ListInstance::new(list));
    let item = Paragraph::new(text)
        .with_props(props)
        .with_list(Some(ListItem::new(instance, 0, large)))
        .with_inlines([Inline::text("Word", text)]);
    let laid = fuzzing::lay_out(&book, &document, &item, 130.0);
    let lines = laid.lines();
    let texts: Vec<&str> = lines.iter().map(|line| line.text()).collect();
    assert_eq!(texts, ["Article 12. ", "Word"]);
    let first = lines.first().ok_or("no line")?;
    assert!(
        (first.height() - pitches[0]).abs() <= GRID,
        "{} pt, case 01's pitch in Word {} pt",
        first.height(),
        pitches[0]
    );
    Ok(())
}

#[test]
fn a_line_of_a_list_label_without_text_is_as_tall_as_an_empty_line() -> TestResult {
    use officewright_layout::ir::{ListDefinition, ListInstance, ListItem, Suffix};

    // Review of #648: a line that holds a list label and no text takes the height an empty
    // line takes, a hypothesis until a Word render. A label of no text (`w:lvlText` empty)
    // and its tab, the word after it too wide for the rest of the line and going to the
    // next: the line of the tab takes the paragraph mark's height. A label "1." of 8 pt and
    // a line break of 11 pt, the paragraph mark 20 pt: the line takes the break's height,
    // as an empty line ended by a break does, not the mark's nor the label's own.
    let book = book()?;
    let (mut document, text) = calibri(11.0);
    let large = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(20.0))
            .with_size_complex_script(Pt(20.0)),
    );
    let item = |document: &mut Document, label: &str, label_style, mark, inlines: Vec<Inline>| {
        let level = officewright_layout::ir::Level::default()
            .with_text(
                (!label.is_empty())
                    .then(|| officewright_layout::ir::LevelTextPart::Literal(label.into())),
            )
            .with_suffix(Suffix::Tab);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        Paragraph::new(mark)
            .with_list(Some(ListItem::new(instance, 0, label_style)))
            .with_inlines(inlines)
    };
    let empty = Paragraph::new(text).with_inlines([Inline::text("", text)]);
    let empty_height = lay_out(&book, &document, &empty)
        .lines()
        .first()
        .ok_or("no line")?
        .height();
    let tabbed = item(
        &mut document,
        "",
        text,
        text,
        vec![Inline::text("Characteristically", text)],
    );
    let laid = fuzzing::lay_out(&book, &document, &tabbed, 100.0);
    let texts: Vec<&str> = laid.lines().iter().map(|line| line.text()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(!texts.first().ok_or("no line")?.contains('C'), "{texts:?}");
    let first = laid.lines().first().ok_or("no line")?.height();
    assert!(
        (first - empty_height).abs() < 1e-9,
        "{first} pt, {empty_height} pt"
    );
    let small = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(8.0))
            .with_size_complex_script(Pt(8.0)),
    );
    let broken = item(
        &mut document,
        "1.",
        small,
        large,
        vec![
            Inline::line_break(Default::default(), text),
            Inline::text("Word", text),
        ],
    );
    let laid = lay_out(&book, &document, &broken);
    let first = laid.lines().first().ok_or("no line")?.height();
    assert!(
        (first - empty_height).abs() < 1e-9,
        "{first} pt, {empty_height} pt"
    );
    Ok(())
}

#[test]
fn a_list_label_s_leading_counts_as_word_s_lines_show() -> TestResult {
    use officewright_layout::ir::{
        Level, LevelTextPart, ListDefinition, ListInstance, ListItem, Suffix,
    };

    // Review of #648: Word's reference of `generated/cv-en-sidebar-open` has five items of
    // Liberation Sans 9 pt whose bullet takes the paragraph mark's 10 pt, 45.12 pt from the
    // first to the last. With the label's ascent and its leading, 0.327 + 9.053, over the
    // text's descent, 1.907, the lines are 11.287 pt and the four 45.15 pt; without the
    // leading 45.02. Word rounds each position to 1/600 in, so the span between two may be a
    // step off; the leading's lines reproduce Word's positions for about three starting
    // offsets in four, those without it for about one in seven. The test takes 0.06 pt,
    // which keeps the first and refuses the second.
    let book = book()?;
    let word = word_lines_in("generated", "cv-en-sidebar-open")?;
    let bullets: Vec<f64> = word
        .iter()
        .filter(|line| line.text.starts_with('\u{2022}'))
        .map(|line| line.top)
        .collect();
    assert_eq!(bullets.len(), 5, "{bullets:?}");
    let span = bullets.last().ok_or("no line")? - bullets.first().ok_or("no line")?;
    let (mut document, mark) = liberation(10.0);
    let text = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(9.0)),
    );
    let level = Level::default()
        .with_text([LevelTextPart::Literal("\u{2022}".into())])
        .with_suffix(Suffix::Tab);
    let list = document.add_list(ListDefinition::default().with_levels([level]));
    let instance = document.add_list_instance(ListInstance::new(list));
    let props = ParagraphProps::default().with_indent(
        Indent::default()
            .with_start(Pt(18.0))
            .with_first_line(Pt(-18.0)),
    );
    let item = Paragraph::new(mark)
        .with_props(props)
        .with_list(Some(ListItem::new(instance, 0, mark)))
        .with_inlines([Inline::text("Project planning", text)]);
    let height = lay_out(&book, &document, &item)
        .lines()
        .first()
        .ok_or("no line")?
        .height();
    let ours = 4.0 * height;
    assert!((ours - span).abs() <= 0.06, "{ours} pt, Word's {span} pt");
    Ok(())
}

#[test]
fn a_line_of_two_fonts_puts_each_one_s_leading_on_its_own_ascent() -> TestResult {
    // #657: Word's reference of `E-bold-italic-missing`, cases 09 to 12: a label in Calibri
    // 11 pt and a sample in Liberation Sans 11 pt on one line, 13.44 pt apart. Calibri has
    // the taller ascent and no leading; Liberation Sans's leading on its own shorter ascent
    // adds nothing: 10.474 + 2.954 = 13.428 pt. The largest leading above the largest
    // ascent would make 13.788 pt.
    let book = book()?;
    let word = word_lines("E-bold-italic-missing")?;
    let top = |case: &str| -> TestResult<f64> {
        Ok(word
            .iter()
            .find(|line| line.text.starts_with(case))
            .ok_or("no such line")?
            .top)
    };
    let pitch = top("Case 11")? - top("Case 10")?;
    let (mut document, calibri) = calibri(11.0);
    let liberation = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(11.0)),
    );
    let paragraph = Paragraph::new(calibri).with_inlines([
        Inline::text("Case 10: Liberation Sans 11 pt italic: ", calibri),
        Inline::text("Hamburgefonts gjpqy", liberation),
    ]);
    let laid = lay_out(&book, &document, &paragraph);
    let height = laid.lines().first().ok_or("no line")?.height();
    assert!(
        (height - pitch).abs() <= GRID,
        "{height} pt, Word's {pitch} pt"
    );
    Ok(())
}
