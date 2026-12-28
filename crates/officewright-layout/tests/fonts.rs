//! Fonts in the layout, with the test fonts of tests/fonts/ at the repository root, which
//! keep their own licenses (THIRD-PARTY-NOTICES.md) and are not part of this crate, so
//! this test is not in the published crate: line heights against Word's, and the font
//! each character of a paragraph is drawn in.
#![cfg(feature = "fuzzing")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use officewright_core::Pt;
use officewright_font::{FontBook, FontFace, FontOrigin, FontRequest};
use officewright_layout::fuzzing::{self, TypoMetrics};
use officewright_layout::ir::{Document, FontDescription, Inline, Paragraph, RunFonts, RunStyle};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn face(path: &str) -> TestResult<FontFace> {
    let data = std::fs::read(repository().join("tests/fonts").join(path))?;
    Ok(FontFace::from_bytes(data, 0)?)
}

/// Word's line pitch for each paragraph of `E-line-fonts.docx`, by the start of its
/// lines' text ("Calibri 11 pt"): the mean distance between the tops of its ten lines in
/// the reference PDF, from `geometry.json`.
fn word_pitches() -> TestResult<Vec<(String, f64)>> {
    let path = repository().join("tests/corpus/reference/word-rules/E-line-fonts/geometry.json");
    let json = std::fs::read_to_string(path)?;
    let mut lines = json.lines();
    let mut tops: Vec<(String, f64)> = Vec::new();
    while let Some(line) = lines.next() {
        let Some(text) = line.trim().strip_prefix("\"text\": \"") else {
            continue;
        };
        let Some((paragraph, _)) = text.split_once(", line ") else {
            continue;
        };
        // "box": [ then x, then the top.
        let _ = lines.next();
        let _ = lines.next();
        let top: f64 = lines
            .next()
            .ok_or("no top")?
            .trim()
            .trim_end_matches(',')
            .parse()?;
        tops.push((paragraph.to_owned(), top));
    }
    let mut pitches: Vec<(String, f64)> = Vec::new();
    for (name, _) in &tops {
        if pitches.iter().any(|(known, _)| known == name) {
            continue;
        }
        let paragraph: Vec<f64> = tops
            .iter()
            .filter(|(other, _)| other == name)
            .map(|(_, top)| *top)
            .collect();
        let (Some(first), Some(last)) = (paragraph.first(), paragraph.last()) else {
            continue;
        };
        pitches.push((name.clone(), (last - first) / (paragraph.len() - 1) as f64));
    }
    Ok(pitches)
}

#[test]
fn line_heights_are_words_for_the_metric_twins() -> TestResult {
    let pitches = word_pitches()?;
    let twins = [
        ("Calibri", "carlito/Carlito-Regular.ttf"),
        ("Arial", "liberation/LiberationSans-Regular.ttf"),
        ("Times New Roman", "liberation/LiberationSerif-Regular.ttf"),
        ("Courier New", "liberation/LiberationMono-Regular.ttf"),
        ("Liberation Sans", "liberation/LiberationSans-Regular.ttf"),
        // A CFF font that sets USE_TYPO_METRICS: Word takes its Windows metrics.
        ("Noto Sans", "noto/NotoSans-Regular.otf"),
    ];
    let mut checked = 0;
    for (word_font, file) in twins {
        let face = face(file)?;
        for size in [11.0, 12.0] {
            let name = format!("{word_font} {size} pt");
            let (_, word) = pitches
                .iter()
                .find(|(paragraph, _)| *paragraph == name)
                .ok_or_else(|| format!("no paragraph {name}"))?;
            let ours = fuzzing::line_metrics(&face, size, TypoMetrics::default()).height;
            // pdftotext gives the tops to about 0.12 pt; the mean of nine steps is good
            // to about 0.02 pt.
            assert!(
                (ours - word).abs() < 0.02,
                "{name}: ours {ours:.4}, Word {word:.4}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
    Ok(())
}

/// The line heights that fonts standing in for Microsoft's take are those of Word's pages.
#[test]
fn line_heights_of_stand_ins_are_words_for_the_fonts_they_replace() -> TestResult {
    let pitches = word_pitches()?;
    let mut book = FontBook::new();
    book.add_dir(repository().join("tests/fonts"))?;
    for family in ["Georgia"] {
        let resolution = book.resolve(&FontRequest::new(family).character_fallback(true));
        let em = resolution.line_height().ok_or("no line height")?;
        for size in [11.0, 12.0] {
            let name = format!("{family} {size} pt");
            let (_, word) = pitches
                .iter()
                .find(|(paragraph, _)| *paragraph == name)
                .ok_or_else(|| format!("no paragraph {name}"))?;
            let ours = f64::from(em) / 10_000.0 * size;
            assert!(
                (ours - word).abs() < 0.02,
                "{name}: ours {ours:.4}, Word {word:.4}"
            );
        }
    }
    Ok(())
}

/// The line height of Georgia is the least-squares one of what Word shows.
#[test]
fn the_line_height_of_georgia_is_measured_to_its_fourth_digit() -> TestResult {
    // How far the last of twelve lines is below the first, in pt, by size: the cases of
    // Georgia that the group `named` of family 2 of `tools/word-sweep` shows. Word puts
    // baselines on the dots of its printer, 0.12 pt apart.
    let sweep = [
        (8.0, 99.96),
        (9.0, 112.44),
        (10.0, 124.92),
        (10.5, 131.28),
        (11.0, 137.52),
        (12.0, 149.88),
        (14.0, 174.99),
        (36.0, 449.93),
    ];
    let resolution = book()?.resolve(&FontRequest::new("Georgia").character_fallback(true));
    let height = f64::from(resolution.line_height().ok_or("no line height")?);
    let (mut products, mut squares) = (0.0, 0.0);
    for (size, word) in sweep {
        let ems = 11.0 * size;
        let ours = height / 10_000.0 * ems;
        assert!((ours - word).abs() < 0.12, "{size} pt: {ours:.3}, {word}");
        products += ems * word;
        squares += ems * ems;
    }
    let least_squares = products / squares * 10_000.0;
    assert!((height - least_squares).abs() <= 0.5, "{least_squares:.2}");
    Ok(())
}

/// Text in the font that stands in for Georgia stands where Word's text in Georgia does.
#[test]
fn baselines_of_a_stand_in_are_words_for_the_font_it_replaces() -> TestResult {
    // The first baseline below the top of the text, in pt. First by page 7 of the reference
    // of `E-line-fonts`, whose shading begins at that top: the middle of what the pixel rows
    // of the letters' feet allow (10.07 to 10.12 and 10.89 to 11.07). Then the cases of
    // Georgia in the group `named` of family 2 of `tools/word-sweep`, whose text begins
    // 84 pt down each page. Word puts baselines on the dots of its printer, 0.12 pt apart.
    let shading = [(11.0, 10.09), (12.0, 10.98)];
    let sweep = [
        (8.0, 7.34),
        (9.0, 8.30),
        (10.0, 9.26),
        (10.5, 9.62),
        (11.0, 10.10),
        (12.0, 11.06),
        (14.0, 12.86),
        (36.0, 33.02),
    ];
    let book = book()?;
    for (size, word) in shading.into_iter().chain(sweep) {
        let mut document = Document::default();
        let georgia = RunStyle::default()
            .with_fonts(RunFonts::new("Georgia"))
            .with_size(Pt(size));
        let id = document.add_run_style(georgia);
        let paragraph = Paragraph::new(id).with_inlines([Inline::text("Hxgp", id)]);
        let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
        let ours = laid.lines().first().ok_or("no line")?.baseline();
        assert!(
            (ours - word).abs() < 0.12,
            "{size} pt: ours {ours:.3}, Word {word:.3}"
        );
    }
    Ok(())
}

#[test]
fn use_typo_metrics_counts_for_truetype_fonts_only() -> TestResult {
    // Noto Sans (CFF) sets the flag; its typographic line is 11 % shorter.
    let noto = face("noto/NotoSans-Regular.otf")?;
    let windows = fuzzing::line_metrics(&noto, 11.0, TypoMetrics::default()).height;
    let typo = fuzzing::line_metrics(&noto, 11.0, TypoMetrics::Always).height;
    assert!((windows - 16.709).abs() < 0.01, "{windows}");
    assert!((typo - 14.982).abs() < 0.01, "{typo}");
    // Liberation Sans (TrueType) with the flag set takes its typographic metrics.
    let mut data =
        std::fs::read(repository().join("tests/fonts/liberation/LiberationSans-Regular.ttf"))?;
    set_use_typo_metrics(&mut data)?;
    let flagged = FontFace::from_bytes(data, 0)?;
    let plain = face("liberation/LiberationSans-Regular.ttf")?;
    let ours = fuzzing::line_metrics(&flagged, 11.0, TypoMetrics::default());
    let typo = fuzzing::line_metrics(&flagged, 11.0, TypoMetrics::Always);
    let windows = fuzzing::line_metrics(&plain, 11.0, TypoMetrics::default());
    assert_eq!(ours, typo);
    assert_ne!(ours, windows);
    Ok(())
}

/// Sets `USE_TYPO_METRICS` in a single font's `OS/2` table.
fn set_use_typo_metrics(font: &mut [u8]) -> TestResult {
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes(font.get(at..at + 2)?.try_into().ok()?))
    };
    let tables = usize::from(u16_at(4).ok_or("no table count")?);
    let record = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&record| font.get(record..record + 4) == Some(&b"OS/2"[..]))
        .ok_or("no OS/2")?;
    let os2 = u32::from_be_bytes(
        font.get(record + 8..record + 12)
            .ok_or("short record")?
            .try_into()?,
    );
    let selection = font
        .get_mut(usize::try_from(os2)? + 63)
        .ok_or("short OS/2")?;
    *selection |= 0x80;
    Ok(())
}

fn book() -> TestResult<FontBook> {
    let mut book = FontBook::new();
    book.add_dir(repository().join("tests/fonts"))?;
    Ok(book)
}

/// The family of each run of a paragraph of `text` in `style`, with the run's text.
fn families(
    book: &FontBook,
    style: RunStyle,
    inlines: impl Fn(officewright_layout::ir::RunStyleId) -> Vec<Inline>,
) -> Vec<(String, String)> {
    let mut document = Document::default();
    let id = document.add_run_style(style);
    let paragraph = fuzzing::paragraph(book, &document, &inlines(id));
    paragraph
        .runs()
        .iter()
        .map(|run| {
            (
                run.text().to_owned(),
                run.face().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[test]
fn draws_each_character_in_a_font_that_has_it() -> TestResult {
    let book = book()?;
    let calibri = RunStyle::default().with_fonts(RunFonts::new("Calibri"));
    // Calibri is drawn in Carlito; Ԕ (Komi Lje) is not in Carlito, but in Noto Sans; 中
    // is in no test font.
    let runs = families(&book, calibri.clone(), |id| {
        vec![Inline::text("Добрый день Ԕ", id)]
    });
    assert_eq!(
        runs,
        [
            ("Добрый день ".to_owned(), "Carlito".to_owned()),
            ("Ԕ".to_owned(), "Noto Sans".to_owned()),
        ]
    );
    let mut document = Document::default();
    let id = document.add_run_style(calibri);
    let paragraph = fuzzing::paragraph(&book, &document, &[Inline::text("a\u{4E2D}", id)]);
    let messages: Vec<&str> = paragraph
        .report()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert!(
        messages.contains(&"no font has 1 character of the Han script, such as U+4E2D '中'; the missing-glyph shape is drawn"),
        "{messages:?}"
    );
    // Which font Word has 中 in, and on lines how high, the layout does not know.
    assert!(
        messages.contains(
            &"\"Calibri\" → \"Carlito\" (metric-compatible substitute), East Asian text on lines \
              as high as those of \"SimSun\" and \"MS Gothic\", with the same baseline"
        ),
        "{messages:?}"
    );
    Ok(())
}

/// The text of each stretch of `text` in Georgia that is drawn in one family, with that
/// family.
fn in_georgia(book: &FontBook, text: &str, bold: bool) -> Vec<(String, String)> {
    let georgia = RunStyle::default()
        .with_fonts(RunFonts::new("Georgia"))
        .with_bold(bold);
    let mut stretches: Vec<(String, String)> = Vec::new();
    for (text, family) in families(book, georgia, |id| vec![Inline::text(text, id)]) {
        match stretches.last_mut() {
            Some((before, last)) if *last == family => before.push_str(&text),
            _ => stretches.push((text, family)),
        }
    }
    stretches
}

#[test]
fn draws_what_gelasio_lacks_of_georgia_in_liberation_serif() -> TestResult {
    // Gelasio has the Latin letters, digits and punctuation, no Cyrillic letters, no bullet
    // and, of the Greek letters, Σ, μ, Ε, Ω, Ρ and Ι among others: a Greek word is in one
    // font.
    let (gelasio, liberation) = ("Gelasio", "Liberation Serif");
    let book = book()?;
    for bold in [false, true] {
        for (text, expected) in [
            (
                "Договір № 25",
                vec![("Договір", liberation), (" № 25", gelasio)],
            ),
            (
                "Συμφωνία 25, ΓΕΩΡΓΙΑ",
                vec![
                    ("Συμφωνία", liberation),
                    (" 25, ", gelasio),
                    ("ΓΕΩΡΓΙΑ", liberation),
                ],
            ),
            ("● Item", vec![("●", liberation), (" Item", gelasio)]),
            // A mark takes its letter along, with the marks that letter has already; one
            // that shows nothing does not, nor one Gelasio has.
            (
                "Xa\u{301}\u{338}b",
                vec![
                    ("X", gelasio),
                    ("a\u{301}\u{338}", liberation),
                    ("b", gelasio),
                ],
            ),
            ("a\u{301}b\u{200D}c", vec![("a\u{301}b\u{200D}c", gelasio)]),
        ] {
            let expected: Vec<(String, String)> = expected
                .into_iter()
                .map(|(text, family)| (text.to_owned(), family.to_owned()))
                .collect();
            assert_eq!(in_georgia(&book, text, bold), expected, "bold: {bold}");
        }
    }
    // Neither has Ԕ, which comes from the font that has it.
    let runs = in_georgia(&book, "Ԕ", false);
    assert_eq!(runs, [("Ԕ".to_owned(), "Noto Sans".to_owned())]);
    // Nor is a letter that has a mark none of the two draws torn from its text.
    let runs = in_georgia(&book, "a\u{20DD}b", false);
    assert_eq!(runs, [("a\u{20DD}b".to_owned(), gelasio.to_owned())]);
    Ok(())
}

#[test]
fn another_font_of_the_run_helps_out_with_all_its_characters() -> TestResult {
    // Text in Calibri whose East Asian font is Georgia: Ԛ, which neither Carlito nor Gelasio
    // has, comes from the font for the rest of Georgia, before any other font that has it.
    let book = book()?;
    let fonts = RunFonts::new("Calibri").with_east_asia("Georgia");
    let style = RunStyle::default().with_fonts(fonts);
    let runs = families(&book, style, |id| vec![Inline::text("Ԛ", id)]);
    assert_eq!(runs, [("Ԛ".to_owned(), "Liberation Serif".to_owned())]);
    Ok(())
}

#[test]
fn a_line_that_mixes_gelasio_and_liberation_serif_is_as_high_as_one_in_georgia() -> TestResult {
    let book = book()?;
    for bold in [false, true] {
        let mut document = Document::default();
        let style = RunStyle::default()
            .with_fonts(RunFonts::new("Georgia"))
            .with_size(Pt(12.0))
            .with_bold(bold);
        let id = document.add_run_style(style);
        let mut baseline = None;
        for text in [
            "Contract 25",
            "",
            "Договір № 25, від 12.03.2026",
            "Договір",
            "Συμφωνία 25",
            "● Item",
            "a\u{338}b",
        ] {
            let paragraph = Paragraph::new(id).with_inlines([Inline::text(text, id)]);
            let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
            let [line] = laid.lines() else {
                return Err(format!("{text}: {} lines", laid.lines().len()).into());
            };
            // 1.1361 em, as Word sets Georgia, and the baseline where the Latin line has it.
            let height = line.height();
            assert!((height - 13.6332).abs() < 1e-9, "{text}, {bold}: {height}");
            let first = *baseline.get_or_insert(line.baseline());
            assert!(
                (line.baseline() - first).abs() < 1e-9,
                "{text}, {bold}: {} is not {first}",
                line.baseline()
            );
        }
    }
    Ok(())
}

/// Word has the fonts whose metric twins stand in for them here, and sets their text on their
/// own lines, whatever the font table says of them.
#[test]
fn a_font_whose_twin_is_there_has_its_line_whatever_character_set_the_font_table_gives()
-> TestResult {
    // Review of #955: LibreOffice 3 wrote Liberation Serif with the Japanese character set.
    // The lines of 10 pt text, and what stands in for the font.
    for (font, height, twin) in [
        ("Times New Roman", 11.499, "Liberation Serif"),
        ("Calibri", 12.207, "Carlito"),
    ] {
        let mut document = Document::default();
        document.add_font(FontDescription::new(font).with_east_asian(true));
        let style = RunStyle::default().with_fonts(RunFonts::new(font));
        let id = document.add_run_style(style.with_size(Pt(10.0)));
        let inlines = [Inline::text("Column 1", id)];
        let paragraph = Paragraph::new(id).with_inlines(inlines.clone());
        let laid = fuzzing::lay_out(&book()?, &document, &paragraph, 400.0);
        let [line] = laid.lines() else {
            return Err(format!("{font}: {} lines", laid.lines().len()).into());
        };
        let found = line.height();
        assert!((found - height).abs() < 1e-3, "{font}: {found}");
        let report = fuzzing::paragraph(&book()?, &document, &inlines);
        let messages: Vec<&str> = report
            .report()
            .iter()
            .map(|entry| entry.message())
            .collect();
        let replaced = format!("\"{font}\" → \"{twin}\" (metric-compatible substitute)");
        assert_eq!(messages, [replaced]);
    }
    Ok(())
}

/// Text of a font whose lines the font crate knows is on those, and on the common line of SimSun
/// and MS Gothic only where it is the East Asian text of a font without East Asian characters:
/// for every font of the Word sweep and Microsoft YaHei, by each of its names, whatever the
/// document's font table says of it.
#[test]
fn text_of_every_font_with_measured_lines_is_on_them() -> TestResult {
    const COMMON: f64 = 12.96875;
    const SIM_SUN: &str = "on lines as high as those of \"SimSun\" and \"MS Gothic\"";
    let native = [
        ("等线", "DengXian"),
        ("맑은 고딕", "Malgun Gothic"),
        ("微軟正黑體", "Microsoft JhengHei"),
        ("微软雅黑", "Microsoft YaHei"),
        ("游ゴシック Light", "Yu Gothic Light"),
    ];
    let sweep = std::fs::read_to_string(repository().join("tests/corpus/word-sweep/S2.json"))?;
    let mut names: BTreeMap<&str, &str> = sweep
        .split("\"params\":{\"font\":\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(|name| (name, name))
        .chain(native)
        .collect();
    names.insert("Microsoft YaHei", "Microsoft YaHei");
    // Fallbacks of every design, which have the metrics of none of the fonts.
    let mut book = FontBook::new();
    let gelasio = repository().join("tests/fonts/gelasio/Gelasio-Regular.ttf");
    for name in ["DejaVu Sans", "DejaVu Serif", "DejaVu Sans Mono"] {
        book.add_bytes_as(std::fs::read(&gelasio)?, FontOrigin::User, name)?;
    }
    let (mut latin, mut east_asian) = (Vec::new(), Vec::new());
    for (&name, &family) in &names {
        let resolution = book.resolve(&FontRequest::new(name).character_fallback(true));
        let lines = resolution.line_height().zip(resolution.line_baseline());
        let Some((height, baseline)) = lines else {
            continue;
        };
        let own = (f64::from(height) / 1000.0, f64::from(baseline) / 1000.0);
        let of_east_asia = resolution.line_is_east_asian();
        if of_east_asia {
            east_asian.push(family);
        } else {
            latin.push(family);
        }
        for described in [None, Some(false), Some(true)] {
            let mut document = Document::default();
            if let Some(described) = described {
                document.add_font(FontDescription::new(name).with_east_asian(described));
            }
            let style = RunStyle::default().with_fonts(RunFonts::new(name));
            let id = document.add_run_style(style.with_size(Pt(10.0)));
            // A letter, characters no font has, and the mark of an empty paragraph.
            for text in ["A", "中", "한", "☐", ""] {
                let case = format!("{text:?} in {name}, {described:?}");
                let inlines = [Inline::text(text, id)];
                let paragraph = Paragraph::new(id).with_inlines(inlines);
                let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
                let line = laid.lines().first().ok_or("no line")?;
                let common = !of_east_asia && ["中", "한"].contains(&text);
                if common {
                    assert!((line.height() - COMMON).abs() < 1e-9, "{case}: {line:?}");
                } else {
                    let found = (line.height(), line.baseline());
                    assert!((found.0 - own.0).abs() < 1e-9, "{case}: {found:?}, {own:?}");
                    assert!((found.1 - own.1).abs() < 1e-9, "{case}: {found:?}, {own:?}");
                }
                if text.is_empty() {
                    continue;
                }
                let messages: Vec<&str> = laid
                    .report()
                    .iter()
                    .map(|entry| entry.message())
                    .filter(|message| message.contains(" → "))
                    .collect();
                let [message] = messages[..] else {
                    return Err(format!("{case}: {messages:?}").into());
                };
                let named =
                    format!(", the text it draws on lines as high as those of \"{family}\"");
                assert!(message.contains(&named), "{case}: {message}");
                assert_eq!(message.contains(SIM_SUN), common, "{case}: {message}");
            }
        }
    }
    east_asian.sort_unstable();
    let twice = native.iter().flat_map(|&(_, family)| [family, family]);
    assert!(east_asian.iter().copied().eq(twice), "{east_asian:?}");
    assert_eq!(latin.len(), 27, "{latin:?}");
    Ok(())
}

/// Text in a font Word has is on the common line of East Asian fonts where nobody measured its
/// own, whatever other name the document's font table gives it; that of a font Word lacks is on
/// the lines of its other name.
#[test]
fn text_of_a_font_word_has_is_not_on_the_lines_of_its_other_name() -> TestResult {
    let mut book = FontBook::new();
    let sans = repository().join("tests/fonts/liberation/LiberationSans-Regular.ttf");
    book.add_bytes(std::fs::read(sans)?, FontOrigin::User)?;
    let common = (12.96875, "\"SimSun\" and \"MS Gothic\"");
    for (name, (height, lines)) in [
        ("SimSun", common),
        ("ＭＳ ゴシック", common),
        ("PMingLiU", common),
        ("Absent Song", (17.15, "\"Microsoft YaHei\"")),
    ] {
        let mut document = Document::default();
        let described = FontDescription::new(name).with_east_asian(true);
        document.add_font(described.with_alternative_name(Some("Microsoft YaHei".into())));
        let style = RunStyle::default().with_fonts(RunFonts::new(name));
        let id = document.add_run_style(style.with_size(Pt(10.0)));
        for text in ["A", "中"] {
            let paragraph = Paragraph::new(id).with_inlines([Inline::text(text, id)]);
            let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
            let line = laid.lines().first().ok_or("no line")?;
            assert!(
                (line.height() - height).abs() < 1e-9,
                "{text} in {name}: {line:?}"
            );
            let entry = format!("on lines as high as those of {lines}, with the same baseline");
            let mut messages = laid.report().iter().map(|entry| entry.message());
            assert!(
                messages.any(|message| message.ends_with(&entry)),
                "{name}: {entry}"
            );
        }
    }
    Ok(())
}

/// The report says of a missing font's lines only that the text its stand-in draws is on them:
/// a letter that one lacks is on the lines of the font that draws it.
#[test]
fn the_report_claims_measured_lines_only_for_what_the_stand_in_draws() -> TestResult {
    let mut book = FontBook::new();
    let fonts = repository().join("tests/fonts");
    let gelasio = std::fs::read(fonts.join("gelasio/Gelasio-Regular.ttf"))?;
    book.add_bytes_as(gelasio, FontOrigin::User, "Caladea")?;
    let serif = std::fs::read(fonts.join("liberation/LiberationSerif-Regular.ttf"))?;
    book.add_bytes(serif, FontOrigin::User)?;
    let mut document = Document::default();
    let style = RunStyle::default().with_fonts(RunFonts::new("Cambria"));
    let id = document.add_run_style(style.with_size(Pt(10.0)));
    for (text, height) in [("Contract", 11.723), ("Привет", 11.499)] {
        let paragraph = Paragraph::new(id).with_inlines([Inline::text(text, id)]);
        let laid = fuzzing::lay_out(&book, &document, &paragraph, 400.0);
        let line = laid.lines().first().ok_or("no line")?;
        assert!((line.height() - height).abs() < 1e-3, "{text}: {line:?}");
        let mut messages = laid.report().iter().map(|entry| entry.message());
        let entry = ", the text it draws on lines as high as those of \"Cambria\", with the same \
                     baseline";
        assert!(messages.any(|message| message.ends_with(entry)), "{text}");
    }
    Ok(())
}

#[test]
fn the_report_names_both_fonts_that_stand_in_for_georgia() -> TestResult {
    let book = book()?;
    let messages = |text: &str| -> Vec<String> {
        let mut document = Document::default();
        let georgia = RunStyle::default().with_fonts(RunFonts::new("Georgia"));
        let id = document.add_run_style(georgia);
        let paragraph = fuzzing::paragraph(&book, &document, &[Inline::text(text, id)]);
        let report = paragraph.report().iter();
        report.map(|entry| entry.message().to_owned()).collect()
    };
    let gelasio = "\"Georgia\" → \"Gelasio\" (metric-compatible substitute), \
                   the text it draws on lines as high as those of \"Georgia\", with the same \
                   baseline";
    assert_eq!(messages("Contract"), [gelasio]);
    for text in ["25 Договір", "● Item"] {
        let ch = text
            .chars()
            .find(|ch| "Д●".contains(*ch))
            .ok_or("no char")?;
        let lacks = format!(
            "\"Georgia\" has no glyph for some characters, such as U+{:04X} '{ch}'; they are \
             drawn in \"Liberation Serif\"",
            u32::from(ch)
        );
        assert_eq!(messages(text), [lacks.as_str(), gelasio], "{text}");
    }
    assert_eq!(
        messages("Ω"),
        [
            "\"Georgia\" has glyphs for only some letters of the Greek script; all of them are \
             drawn in \"Liberation Serif\"",
            gelasio
        ]
    );
    Ok(())
}

#[test]
fn draws_list_bullets_of_missing_symbol_fonts() -> TestResult {
    let book = book()?;
    let calibri = RunStyle::default().with_fonts(RunFonts::new("Calibri"));
    let runs = families(&book, calibri, |id| {
        vec![
            Inline::symbol("Symbol", 0xF0B7, id),
            Inline::symbol("Wingdings", 0xF0A7, id),
            Inline::symbol("Wingdings", 0xF0FC, id),
        ]
    });
    let text: String = runs.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(text, "\u{2022}\u{25AA}\u{2713}");
    // Every bullet comes from a font that has it.
    assert!(
        runs.iter().all(|(_, family)| !family.is_empty()),
        "{runs:?}"
    );
    Ok(())
}

#[test]
fn every_paragraph_keeps_what_the_layout_relies_on() -> TestResult {
    let book = book()?;
    let texts = [
        "The quick brown fox jumps over the lazy dog. ffi fl",
        "Съешь же ещё этих мягких французских булок, да выпей чаю.",
        "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία.",
        "مرحبا بالعالم",
        "漢字かなカナ 한국어",
        "e\u{301} a\u{308}\u{332} \u{1F600} \u{200D}\u{FE0F}",
        "\u{149}\u{338} ß\u{338} a\u{301}\u{338}\u{200D}b =\u{338} μΩ ●\u{338}",
    ];
    let styles = [
        RunStyle::default().with_fonts(RunFonts::new("Georgia")),
        RunStyle::default()
            .with_fonts(RunFonts::new("Georgia"))
            .with_caps(true),
        RunStyle::default().with_fonts(RunFonts::new("Calibri")),
        RunStyle::default()
            .with_fonts(RunFonts::new("Times New Roman"))
            .with_bold(true)
            .with_caps(true),
        RunStyle::default()
            .with_fonts(RunFonts::new("Courier New"))
            .with_small_caps(true)
            .with_size(Pt(9.0)),
        RunStyle::default()
            .with_fonts(RunFonts::new("Arial"))
            .with_complex_script(true),
    ];
    for style in styles {
        let mut document = Document::default();
        let id = document.add_run_style(style);
        for text in texts {
            fuzzing::check_paragraph(&book, &document, &[Inline::text(text, id)])
                .map_err(|err| format!("{text}: {err}"))?;
        }
    }
    Ok(())
}

#[test]
fn a_bold_character_drawn_by_a_regular_fallback_is_bold_synthetically() -> TestResult {
    let book = book()?;
    let mut document = Document::default();
    let id = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_bold(true),
    );
    // Carlito Bold draws A; Ԕ only Noto Sans has, and only regular.
    let paragraph = fuzzing::paragraph(&book, &document, &[Inline::text("AԔ", id)]);
    let runs: Vec<(&str, Option<&str>, bool)> = paragraph
        .runs()
        .iter()
        .map(|run| (run.text(), run.face(), run.synthetic_bold()))
        .collect();
    assert_eq!(
        runs,
        [
            ("A", Some("Carlito"), false),
            ("Ԕ", Some("Noto Sans"), true)
        ]
    );
    Ok(())
}

#[test]
fn the_runs_language_reaches_the_shaper() -> TestResult {
    let book = book()?;
    let shaped = |language: Option<&str>| -> TestResult<Vec<u16>> {
        let mut document = Document::default();
        let mut style = RunStyle::default().with_fonts(RunFonts::new("Noto Sans"));
        if let Some(tag) = language {
            style = style.with_language(
                officewright_layout::ir::Language::default().with_latin(Some(tag.into())),
            );
        }
        let id = document.add_run_style(style);
        let paragraph = fuzzing::paragraph(&book, &document, &[Inline::text("\u{15F}\u{163}", id)]);
        let run = paragraph.runs().first().ok_or("no run")?;
        Ok(run.glyphs().iter().map(|glyph| glyph.id()).collect())
    };
    // Romanian ş and ţ with a comma below: Noto Sans' `locl` forms.
    assert_ne!(shaped(None)?, shaped(Some("ro"))?);
    Ok(())
}

#[test]
fn shaping_runs_in_turn_gives_what_each_gives_alone() -> TestResult {
    let faces = [
        face("carlito/Carlito-Regular.ttf")?,
        face("noto/NotoSans-Regular.otf")?,
    ];
    let plain = fuzzing::Settings::new();
    let kerned = fuzzing::Settings::new().with_kerning(true);
    let romanian = fuzzing::Settings::new().with_language("ro");
    let requests = [
        (0, "AVATAR", plain.clone()),
        (0, "AVATAR", kerned.clone()),
        (1, "\u{15F}\u{163} AVATAR", plain.clone()),
        (1, "\u{15F}\u{163} AVATAR", romanian.clone()),
        (1, "\u{15F}\u{163} AVATAR", plain.clone()),
        (0, "AVATAR", plain),
    ];
    let in_turn = fuzzing::shape_in_turn(&faces, &requests);
    assert_eq!(in_turn.len(), requests.len());
    for ((face, text, settings), shaped) in requests.iter().zip(&in_turn) {
        let face = faces.get(*face).ok_or("no face")?;
        assert_eq!(
            *shaped,
            fuzzing::shape(face, text, settings),
            "{text} with {settings:?}"
        );
    }
    // The cases differ, so a shaper that mixed them up would show.
    assert_ne!(in_turn.first(), in_turn.get(1));
    assert_ne!(in_turn.get(2), in_turn.get(3));
    Ok(())
}

#[test]
fn a_run_cut_for_its_length_starts_where_a_cluster_starts() -> TestResult {
    // Noto Sans has a dotted circle (U+25CC), which HarfRust draws before a mark that
    // starts a run: check_paragraph looks for it at the start of every run cut for its
    // length.
    let book = book()?;
    let mut document = Document::default();
    let id = document.add_run_style(RunStyle::default().with_fonts(RunFonts::new("Noto Sans")));
    let texts = [
        "\u{E01}\u{E34}".repeat(2000),
        "\u{915}\u{93F}".repeat(2000),
        "\u{915}\u{94D}\u{937}".repeat(2000),
        format!("{} \u{E34}\u{E01}", "\u{E01}".repeat(1364)),
        format!("e{}", "\u{301}".repeat(2100)),
    ];
    for text in &texts {
        fuzzing::check_paragraph(&book, &document, &[Inline::text(text, id)])
            .map_err(|err| format!("{:?}: {err}", text.chars().take(4).collect::<String>()))?;
        let paragraph = fuzzing::paragraph(&book, &document, &[Inline::text(text, id)]);
        assert!(
            paragraph.runs().len() > 1,
            "{:?}",
            text.chars().take(4).collect::<String>()
        );
    }
    Ok(())
}

#[test]
fn every_test_font_is_within_the_budget_of_its_layout_tables() -> TestResult {
    // Issue #255: the limits leave real fonts a wide margin.
    let mut checked = 0;
    for family in ["carlito", "liberation", "noto"] {
        for entry in std::fs::read_dir(repository().join("tests/fonts").join(family))? {
            let path = entry?.path();
            if !path
                .extension()
                .is_some_and(|extension| extension == "ttf" || extension == "otf")
            {
                continue;
            }
            let data = std::fs::read(&path)?;
            assert!(
                fuzzing::layout_tables_within_budget(&data, 0),
                "{}",
                path.display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 15, "{checked} fonts");
    Ok(())
}

#[test]
fn a_symbol_of_a_font_that_is_not_installed_is_reported_whatever_stands_in() -> TestResult {
    // Times New Roman is not installed; Liberation Serif stands in for it and has a glyph
    // at U+F004 (#567). Its symbol F004 is drawn with that glyph, and reported all the same,
    // since the font it names is not there.
    let book = book()?;
    let mut document = Document::default();
    let id = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    let paragraph = fuzzing::paragraph(
        &book,
        &document,
        &[Inline::symbol("Times New Roman", 0xF004, id)],
    );
    let runs: Vec<(&str, Option<&str>)> = paragraph
        .runs()
        .iter()
        .map(|run| (run.text(), run.face()))
        .collect();
    assert_eq!(runs, [("\u{F004}", Some("Liberation Serif"))]);
    let messages: Vec<&str> = paragraph
        .report()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert!(
        messages.contains(
            &"symbol F004 of \"Times New Roman\" cannot be drawn: the font is not installed"
        ),
        "{messages:?}"
    );
    Ok(())
}

#[test]
fn a_symbol_00ad_of_a_font_that_is_no_symbol_font_is_a_hyphen_in_that_font() -> TestResult {
    // Symbol 00AD of Noto Sans, which is no symbol font, is a hyphen in Noto Sans, no soft
    // hyphen, in a run of its own, as Word draws it between Calibri (`E-sym-plain-font`,
    // cases 06 and 07; #734): a non-breaking hyphen at the advance of Noto Sans's soft
    // hyphen, whose text is a hyphen-minus. Its symbol F0AD is U+F0AD, which it has no
    // glyph for, in a run of its own, as Word draws it (#509). Carlito has no soft hyphen:
    // its symbol 00AD is a hyphen all the same. It is a run of its own: Carlito asked for by
    // name is another PDF font than Carlito drawn for Calibri, which gives Calibri's
    // typographic ascent (#649), as Word draws the text and the symbol in two fonts. In
    // Calibri itself, which is not installed, the hyphen is part of the word, and in Arial it
    // is Liberation Sans's.
    let book = book()?;
    let mut document = Document::default();
    let id = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    let runs = |font: &str, code: u16| -> TestResult<Vec<(String, Option<String>)>> {
        let inlines = [
            Inline::text("ab", id),
            Inline::symbol(font, code, id),
            Inline::text("cd", id),
        ];
        fuzzing::check_paragraph(&book, &document, &inlines)?;
        let paragraph = fuzzing::paragraph(&book, &document, &inlines);
        Ok(paragraph
            .runs()
            .iter()
            .map(|run| (run.text().to_owned(), run.face().map(str::to_owned)))
            .collect())
    };
    let run = |text: &str, face: &str| (text.to_owned(), Some(face.to_owned()));
    assert_eq!(
        runs("Noto Sans", 0x00AD)?,
        [
            run("ab", "Carlito"),
            run("\u{2011}", "Noto Sans"),
            run("cd", "Carlito")
        ]
    );
    let inlines = [
        Inline::text("ab", id),
        Inline::symbol("Noto Sans", 0x00AD, id),
        Inline::text("cd", id),
    ];
    let paragraph = fuzzing::paragraph(&book, &document, &inlines);
    let hyphen = paragraph.runs().get(1).ok_or("no hyphen")?;
    assert_eq!(hyphen.source(), "-");
    let advances: Vec<i32> = hyphen
        .glyphs()
        .iter()
        .map(|glyph| glyph.x_advance())
        .collect();
    assert_eq!(advances, [322]);
    assert_eq!(
        runs("Noto Sans", 0xF0AD)?,
        [
            run("ab", "Carlito"),
            run("\u{F0AD}", "Noto Sans"),
            run("cd", "Carlito")
        ]
    );
    assert_eq!(
        runs("Carlito", 0x00AD)?,
        [
            run("ab", "Carlito"),
            run("\u{2011}", "Carlito"),
            run("cd", "Carlito")
        ]
    );
    assert_eq!(runs("Calibri", 0x00AD)?, [run("ab\u{2011}cd", "Carlito")]);
    assert_eq!(
        runs("Arial", 0x00AD)?,
        [
            run("ab", "Carlito"),
            run("\u{2011}", "Liberation Sans"),
            run("cd", "Carlito")
        ]
    );
    Ok(())
}

#[test]
fn a_symbol_of_a_text_font_that_is_not_installed_is_the_character_in_the_font_drawn_for_it()
-> TestResult {
    // Word reads symbols 0041 and 00E9 of Noto Sans as `A` and `é`, as written
    // (`E-sym-plain-font`, cases 04 and 05). A font that is not installed draws them so with
    // the font that stands in for it, or one that has the character; a code at U+F0xx, which
    // that font need not have the same glyph for, is drawn with its missing-glyph shape and
    // reported.
    let book = book()?;
    let mut document = Document::default();
    let id = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    for (font, code, text, face, missing) in [
        ("Arial", 0x00A7, "\u{A7}", "Liberation Sans", false),
        ("Arial", 0x00A0, "\u{A0}", "Liberation Sans", false),
        (
            "Times New Roman",
            0x00B0,
            "\u{B0}",
            "Liberation Serif",
            false,
        ),
        (
            "Times New Roman",
            0x00B7,
            "\u{B7}",
            "Liberation Serif",
            false,
        ),
        ("Calibri", 0x0041, "A", "Carlito", false),
        ("Garamond", 0x00E9, "\u{E9}", "Liberation Serif", false),
        ("Arial", 0xF0A7, "\u{F0A7}", "Liberation Sans", true),
    ] {
        let paragraph = fuzzing::paragraph(&book, &document, &[Inline::symbol(font, code, id)]);
        let runs: Vec<(&str, &str, Option<&str>)> = paragraph
            .runs()
            .iter()
            .map(|run| (run.text(), run.source(), run.face()))
            .collect();
        assert_eq!(runs, [(text, text, Some(face))], "{font} {code:04X}");
        let reported = paragraph
            .report()
            .iter()
            .any(|entry| entry.message().contains("cannot be drawn"));
        assert_eq!(reported, missing, "{font} {code:04X}");
    }
    // A control character is no tab or break of the line: it is drawn with a missing-glyph
    // shape too.
    for (code, drawn) in [(0x0009, "\u{F009}"), (0x0085, "\u{F085}")] {
        let paragraph = fuzzing::paragraph(&book, &document, &[Inline::symbol("Arial", code, id)]);
        let texts: Vec<&str> = paragraph.runs().iter().map(|run| run.text()).collect();
        assert_eq!(texts, [drawn], "{code:04X}");
    }
    Ok(())
}

#[test]
fn a_soft_hyphen_of_another_run_style_starts_a_run_of_its_own() -> TestResult {
    // A soft hyphen formatted otherwise than the letter before it keeps its own font and
    // size, as Word draws its hyphen (E-soft-hyphen-font), so its run starts with it; one
    // of the letter's run style stays in the letter's run (issue #605).
    let book = book()?;
    let mut document = Document::default();
    let text = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    let large = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Noto Sans"))
            .with_size(Pt(20.0)),
    );
    let runs = |hyphen| -> TestResult<Vec<(String, Option<String>)>> {
        let inlines = [
            Inline::text("ab", text),
            Inline::soft_hyphen(hyphen),
            Inline::text("cd", text),
        ];
        fuzzing::check_paragraph(&book, &document, &inlines)?;
        let paragraph = fuzzing::paragraph(&book, &document, &inlines);
        Ok(paragraph
            .runs()
            .iter()
            .map(|run| (run.text().to_owned(), run.face().map(str::to_owned)))
            .collect())
    };
    let run = |text: &str, face: &str| (text.to_owned(), Some(face.to_owned()));
    assert_eq!(
        runs(large)?,
        [
            run("ab", "Carlito"),
            run("\u{AD}", "Noto Sans"),
            run("cd", "Carlito")
        ]
    );
    assert_eq!(runs(text)?, [run("ab\u{AD}cd", "Carlito")]);
    Ok(())
}
