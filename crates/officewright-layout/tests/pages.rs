//! Pages against Word's: which paragraph starts each page and where its first line is.
//! With the test fonts of tests/fonts/ at the repository root, which keep their own
//! licenses (THIRD-PARTY-NOTICES.md) and are not part of this crate, and Word's
//! reference renders of tests/corpus/word-rules/; so this test is not in the published
//! crate. The rule documents are in Calibri, whose metrics Carlito shares.
#![cfg(feature = "fuzzing")]

mod common;

use common::{TestResult, book, random_paragraph, word_lines};
use officewright_core::{PageSize, Pt};
use officewright_layout::fuzzing;
use officewright_layout::ir::{
    Block, Border, BorderSide, BreakClear, Cell, CompatMode, Document, Inline, LineSpacing,
    Margins, PageSetup, Paragraph, ParagraphProps, PreferredWidth, Row, RunFonts, RunStyle,
    RunStyleId, Section, Spacing, Table, TableBorders, TableLayout, TableProps,
};

/// How far Word's lines may be from ours: the printer's grid of 600 dots per inch and
/// the rounding of the coordinates `pdftotext` writes, as in `tests/lines.rs`.
const GRID: f64 = 0.15;

/// The page of the rule documents: A4 with margins of 1 inch.
fn a4() -> PageSetup {
    PageSetup::new(PageSize::new(Pt(11906.0 / 20.0), Pt(16838.0 / 20.0))).with_margins(
        Margins::default()
            .with_top(Pt(72.0))
            .with_bottom(Pt(72.0))
            .with_left(Pt(72.0))
            .with_right(Pt(72.0)),
    )
}

/// Exact lines of 20 pt with `before` above, as the cases of `E-space-before-top` have.
fn exact(before: f64) -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(before)),
    )
}

fn paragraph(style: RunStyleId, props: ParagraphProps, inlines: Vec<Inline>) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
        .into()
}

/// A table of one cell holding `block`, as `E-space-before-top` has them: as wide as the
/// text, with single borders of 0.5 pt.
fn in_table(block: Block) -> Block {
    let line = BorderSide::Line(Border::default().with_width(Pt(0.5)));
    let borders = TableBorders::default()
        .with_top(line)
        .with_start(line)
        .with_bottom(line)
        .with_end(line)
        .with_inside_horizontal(line)
        .with_inside_vertical(line);
    Table::default()
        .with_grid([Pt(451.3)])
        .with_props(
            TableProps::default()
                .with_width(PreferredWidth::Points(Pt(451.3)))
                .with_layout(TableLayout::Fixed)
                .with_borders(borders),
        )
        .with_rows(vec![
            Row::default().with_cells(vec![Cell::default().with_blocks([block])]),
        ])
        .into()
}

/// A table with `block` in each of its cells, as `random_document` makes them, `next`
/// drawing at random: up to two header rows and up to four more, of up to three cells,
/// some rows that stay on one page, some of an exact or a least height, some cells with a
/// nested table of `block` too, and borders up to 6 pt wide, so that rows are cut over
/// pages, nested tables with them, and header rows are repeated.
fn random_table(block: &Block, next: &mut impl FnMut(u64) -> u64) -> Block {
    use officewright_layout::ir::RowHeight;

    let line = BorderSide::Line(Border::default().with_width(Pt(next(7) as f64)));
    let borders = TableBorders::default()
        .with_top(line)
        .with_start(line)
        .with_bottom(line)
        .with_end(line)
        .with_inside_horizontal(line)
        .with_inside_vertical(line);
    let header = next(3);
    let columns = 1 + next(3) as usize;
    let rows: Vec<Row> = (0..header + 1 + next(4))
        .map(|row| {
            let height = match next(5) {
                0 => RowHeight::Exact(Pt(5.0 + next(60) as f64)),
                1 => RowHeight::AtLeast(Pt(next(400) as f64)),
                _ => RowHeight::Auto,
            };
            let cells: Vec<Cell> = (0..columns)
                .map(|_| {
                    let mut blocks = vec![block.clone()];
                    if next(5) == 0 {
                        blocks.push(in_table(block.clone()));
                    }
                    Cell::default().with_blocks(blocks)
                })
                .collect();
            Row::default()
                .with_header(row < header)
                .with_cant_split(next(4) == 0)
                .with_height(height)
                .with_cells(cells)
        })
        .collect();
    Table::default()
        .with_grid(vec![Pt(150.0); columns])
        .with_props(
            TableProps::default()
                .with_layout(TableLayout::Fixed)
                .with_borders(borders),
        )
        .with_rows(rows)
        .into()
}

/// A floating table of one to twelve rows of `block`, or `block` itself where that is a
/// table, as `random_document` makes them, `next` drawing at random: of no width up to
/// wider than its page, positioned from any edge by a distance either way or by an
/// alignment, with distances from the text or none.
fn floating_table(block: Block, next: &mut impl FnMut(u64) -> u64) -> Block {
    use officewright_layout::ir::{
        AnchorHorizontalAlign, AnchorVerticalAlign, HorizontalAnchor, HorizontalPlacement,
        HorizontalReference, Insets, TablePosition, VerticalAnchor, VerticalPlacement,
        VerticalReference,
    };

    let mut offset = |range: u64| Pt(next(range) as f64 - range as f64 / 4.0);
    let (x, y) = (offset(400), offset(400));
    let across = match next(8) {
        0 => HorizontalPlacement::Align(AnchorHorizontalAlign::Center),
        1 => HorizontalPlacement::Align(AnchorHorizontalAlign::Right),
        2 => HorizontalPlacement::Align(AnchorHorizontalAlign::Outside),
        _ => HorizontalPlacement::Offset(x),
    };
    let down = match next(8) {
        0 => VerticalPlacement::Align(AnchorVerticalAlign::Center),
        1 => VerticalPlacement::Align(AnchorVerticalAlign::Bottom),
        _ => VerticalPlacement::Offset(y),
    };
    let references = (
        match next(3) {
            0 => HorizontalReference::Column,
            1 => HorizontalReference::Margin,
            _ => HorizontalReference::Page,
        },
        match next(4) {
            0 => VerticalReference::Margin,
            1 => VerticalReference::Page,
            _ => VerticalReference::Paragraph,
        },
    );
    let mut distance = || Pt(next(3) as f64 * 9.0);
    let position = TablePosition::default()
        .with_horizontal(
            HorizontalAnchor::default()
                .with_relative_to(references.0)
                .with_placement(across),
        )
        .with_vertical(
            VerticalAnchor::default()
                .with_relative_to(references.1)
                .with_placement(down),
        )
        .with_distances(
            Insets::default()
                .with_left(distance())
                .with_top(distance())
                .with_right(distance())
                .with_bottom(distance()),
        );
    let table = match block {
        Block::Table(table) => table,
        block => {
            let width = match next(5) {
                0 => 0.0,
                1 => 20.0,
                2 => 60.0,
                3 => 200.0,
                _ => 900.0,
            };
            let rows = (0..1 + next(12))
                .map(|_| Row::default().with_cells([Cell::default().with_blocks([block.clone()])]))
                .collect::<Vec<_>>();
            Table::default()
                .with_grid([Pt(width)])
                .with_props(TableProps::default().with_layout(TableLayout::Fixed))
                .with_rows(rows)
        }
    };
    let props = table.props().clone().with_position(Some(position));
    table.with_props(props).into()
}

/// `E-space-before-top.docx` (scripts/make-rule-docs.py) in the IR, in its compatibility
/// mode 15, and the first words of its paragraphs in reading order; `None` for the
/// paragraphs that hold only a page break, which never start a page.
fn space_before_top() -> (Document, Vec<Option<&'static str>>) {
    let mut document = Document::new(
        officewright_layout::ir::DocumentSettings::default()
            .with_compat_mode(officewright_layout::ir::CompatMode::Word2013),
    );
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0)),
    );
    let text = |words: &str| vec![Inline::text(words, style)];
    let case = |words: &str| paragraph(style, exact(24.0), text(words));
    let filler: Vec<Inline> = (1..34)
        .flat_map(|n| {
            let mut line = vec![Inline::text(format!("Filler line {n}"), style)];
            if n < 33 {
                line.push(Inline::line_break(BreakClear::None, style));
            }
            line
        })
        .collect();
    let first = vec![
        case("Case 1: first paragraph of the document, space before 24 pt"),
        paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::page_break(style)],
        ),
        case("Case 2: after a paragraph that holds only a page break"),
        paragraph(
            style,
            exact(24.0).with_page_break_before(true),
            text("Case 3: page break before, space before 24 pt"),
        ),
        paragraph(
            style,
            exact(0.0).with_page_break_before(true),
            text("Control: page break before, space before 0"),
        ),
        paragraph(style, exact(0.0).with_widow_control(false), filler),
        case("Case 4: flowed to a new page; the last paragraph of section 1"),
    ];
    let mut ends_in_break = text("A paragraph with text that ends in a page break.");
    ends_in_break.push(Inline::page_break(style));
    let second = vec![
        case("Case 5: first paragraph of section 2, which starts on a new page"),
        paragraph(style, ParagraphProps::default(), ends_in_break),
        case("Case 6: after a page break that ends a paragraph with text"),
        paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::page_break(style)],
        ),
        in_table(case(
            "Case 7: first paragraph of a table cell at the top of a page",
        )),
        paragraph(
            style,
            ParagraphProps::default(),
            text("Reference paragraph between the two tables, single line spacing."),
        ),
        in_table(case(
            "Case 8: first paragraph of a table cell in the middle of a page",
        )),
        paragraph(
            style,
            ParagraphProps::default(),
            text("End of the document."),
        ),
    ];
    document.add_section(Section::new(a4()).with_blocks(first));
    document.add_section(Section::new(a4()).with_blocks(second));
    let words = vec![
        Some("Case 1:"),
        None,
        Some("Case 2:"),
        Some("Case 3:"),
        Some("Control:"),
        Some("Filler"),
        Some("Case 4:"),
        Some("Case 5:"),
        Some("A"),
        Some("Case 6:"),
        None,
        Some("Case 7:"),
        Some("Reference"),
        Some("Case 8:"),
        Some("End"),
    ];
    (document, words)
}

/// The baseline of the first glyph run `page` draws, in points from the page's top.
fn first_baseline(page: &fuzzing::PageDump) -> Option<f64> {
    page.text()
        .lines()
        .filter(|line| line.starts_with("glyphs "))
        .find_map(|line| {
            let at = line.split_whitespace().find(|word| word.starts_with('@'))?;
            let (_, y) = at.trim_start_matches('@').split_once(',')?;
            y.parse::<f64>().ok().map(|twips| twips / 20.0)
        })
}

#[test]
fn space_above_at_the_top_of_a_page_is_where_word_keeps_it() -> TestResult {
    let book = book()?;
    let (document, words) = space_before_top();
    let laid = fuzzing::paginate(&book, &document, 100)?;
    let word = word_lines("E-space-before-top")?;
    let pages = word.iter().map(|line| line.page).max().unwrap_or(0);
    assert_eq!(laid.pages().len(), pages);
    // Word's text tops are below the line's top by what Calibri reaches above its
    // baseline in an exact 20 pt line: the control paragraph, space before 0 at the top
    // of page 4, has its line's top at the margin.
    let control = word
        .iter()
        .find(|line| line.text.starts_with("Control"))
        .ok_or("no control line")?;
    let offset = control.top - 72.0;
    // Our baselines are below the line's top by what the test font reaches above it in the
    // same line: the control paragraph's line top is its fragment's.
    let ours_control = laid
        .pages()
        .iter()
        .find_map(|page| {
            let fragment = page.fragments().first()?;
            let starts = words
                .get(fragment.paragraph())?
                .is_some_and(|w| w == "Control:");
            starts.then(|| Some(first_baseline(page)? - fragment.top()))?
        })
        .ok_or("no control page of ours")?;
    for (number, page) in laid.pages().iter().enumerate() {
        let first = word
            .iter()
            .find(|line| line.page == number + 1)
            .ok_or("an empty page")?;
        let fragment = page.fragments().first().ok_or("an empty page of ours")?;
        let label = words
            .get(fragment.paragraph())
            .ok_or("no such paragraph")?
            .ok_or_else(|| format!("page {} starts with a page break's paragraph", number + 1))?;
        assert!(
            first.text.starts_with(label),
            "page {}: Word starts it with {:?}, we with {label:?}",
            number + 1,
            first.text
        );
        // Page 8 starts with a table: its fragment is the band, whose top is the table's;
        // the cell's first line is found by its text, below the top border and the space
        // before the paragraph, which a cell keeps at the top of a page.
        let ours = if label.starts_with("Case 7") {
            first_baseline(page).ok_or("no text on the table's page")? - ours_control
        } else {
            fragment.top()
        };
        let theirs = first.top - offset;
        assert!(
            (ours - theirs).abs() <= GRID,
            "page {}: {label} at {ours} where Word has {theirs}",
            number + 1,
        );
    }
    Ok(())
}

#[test]
fn the_pages_of_space_before_top_keep_what_the_layout_relies_on() -> TestResult {
    let book = book()?;
    let (document, _) = space_before_top();
    fuzzing::check_pages(&book, &document, 100)?;
    Ok(())
}

/// The document of `E-line-multiple`, as scripts/make-rule-docs.py writes it: a reference
/// line, then for each multiple of single lines a paragraph of four lines and a reference
/// line after it, and last a paragraph of 1.15 lines whose first line holds a 28 pt run;
/// with the text of each paragraph's first line.
fn line_multiple() -> (Document, Vec<String>) {
    let mut document = Document::default();
    let font = |size: f64| {
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(size))
    };
    let style = document.add_run_style(font(11.0));
    let large = document.add_run_style(font(28.0));
    let spaced = |line: f64| {
        ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(line / 240.0)))
    };
    let broken = |lines: Vec<String>| -> Vec<Inline> {
        let mut inlines = Vec::new();
        for line in lines {
            if !inlines.is_empty() {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text(line, style));
        }
        inlines
    };
    let single = |text: &str| {
        paragraph(
            style,
            ParagraphProps::default(),
            vec![Inline::text(text, style)],
        )
    };
    let above = "Reference line above the first case, single line spacing.";
    let mut blocks = vec![single(above)];
    let mut texts = vec![above.to_owned()];
    let cases = [
        (120.0, "0.5"),
        (200.0, "0.833333"),
        (240.0, "1"),
        (259.0, "1.07917"),
        (276.0, "1.15"),
        (360.0, "1.5"),
        (480.0, "2"),
        (720.0, "3"),
    ];
    for (line, factor) in cases {
        let label = format!("multiple {factor} lines (w:line {line})");
        let lines = (1..=4)
            .map(|n| format!("{label}, line {n}: Hamburgefonts gjpqy"))
            .collect();
        blocks.push(paragraph(style, spaced(line), broken(lines)));
        texts.push(format!("{label}, line 1: Hamburgefonts gjpqy"));
        let after = format!("Reference line after {label}.");
        blocks.push(single(&after));
        texts.push(after);
    }
    let mut mixed = vec![
        Inline::text("multiple 1.15 lines (w:line 276) with a ", style),
        Inline::text("28 pt", large),
        Inline::text(" run, line 1", style),
        Inline::line_break(BreakClear::None, style),
    ];
    mixed.extend(broken(vec![
        "line 2: Hamburgefonts gjpqy".to_owned(),
        "line 3: Hamburgefonts gjpqy".to_owned(),
    ]));
    blocks.push(paragraph(style, spaced(276.0), mixed));
    texts.push("multiple 1.15 lines (w:line 276) with a 28 pt run, line 1".to_owned());
    let after = "Reference line after the mixed case.";
    blocks.push(single(after));
    texts.push(after.to_owned());
    document.add_section(Section::new(a4()).with_blocks(blocks));
    (document, texts)
}

#[test]
fn a_line_of_multiple_spacing_stays_at_the_foot_of_a_page_where_its_text_fits() -> TestResult {
    // Word keeps all four lines of three-line spacing on page 1 of `E-line-multiple`: the
    // last one's text inside the body, the room the spacing adds below it, shaded, 3.8 pt
    // past the bottom margin; page 2 starts with the reference line after them.
    let book = book()?;
    let (document, texts) = line_multiple();
    let laid = fuzzing::paginate(&book, &document, 10)?;
    let word = word_lines("E-line-multiple")?;
    let pages = word.iter().map(|line| line.page).max().unwrap_or(0);
    assert_eq!(laid.pages().len(), pages);
    for (number, page) in laid.pages().iter().enumerate() {
        let first = word
            .iter()
            .find(|line| line.page == number + 1)
            .ok_or("an empty page")?;
        let fragment = page.fragments().first().ok_or("an empty page of ours")?;
        let ours = texts.get(fragment.paragraph()).ok_or("no such paragraph")?;
        assert!(
            fragment.lines().start == 0 && first.text.starts_with(ours.as_str()),
            "page {}: Word starts it with {:?}, we with line {} of {ours:?}",
            number + 1,
            first.text,
            fragment.lines().start,
        );
    }
    Ok(())
}

#[test]
fn the_pages_of_line_multiple_keep_what_the_layout_relies_on() -> TestResult {
    let book = book()?;
    let (document, _) = line_multiple();
    fuzzing::check_pages(&book, &document, 10)?;
    Ok(())
}

/// The cases of `E-line-multiple-foot` above a footnote, 05 to 08, in compatibility mode
/// `mode`, as scripts/make-rule-docs.py writes them, each from the top of a page: a
/// paragraph of exact 20 pt lines whose first references the case's note of one line, an
/// empty paragraph of exact height, the case's two lines spaced 3 lines (05, 06) or 1.15
/// lines (07, 08), the text of the second ending 1 pt above (05, 07) or below (06, 08) the
/// note's line under its separator, and a paragraph after them; widow control off.
fn line_multiple_foot(mode: CompatMode) -> Document {
    use officewright_layout::ir::{
        DocumentSettings, Note, NoteKind, NoteProps, NoteSeparators, VerticalPosition,
    };
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let font = |size: f64| {
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(size))
    };
    let style = document.add_run_style(font(11.0));
    let mark = document.add_run_style(font(11.0).with_vertical(VerticalPosition::Superscript));
    let note_style = document.add_run_style(font(10.0));
    let note_mark = document.add_run_style(font(10.0).with_vertical(VerticalPosition::Superscript));
    let single = ParagraphProps::default()
        .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(1.0)));
    let holding = |inline: Inline| paragraph(style, single.clone(), vec![inline]);
    document.set_note_separators(
        NoteKind::Footnote,
        NoteSeparators::default()
            .with_separator([holding(Inline::separator(style))])
            .with_continuation_separator([holding(Inline::continuation_separator(style))]),
    );
    let exact = |height: f64| {
        ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))))
            .with_widow_control(false)
    };
    // The filler lines and the twips of the empty paragraph that make-rule-docs.py's
    // foot_case computes for each case.
    let cases = [
        ("spaced 3 lines (w:line 720)", 720.0, "above", 30, 351.0),
        ("spaced 3 lines (w:line 720)", 720.0, "below", 30, 391.0),
        ("spaced 1.15 lines (w:line 276)", 276.0, "above", 32, 48.0),
        ("spaced 1.15 lines (w:line 276)", 276.0, "below", 32, 88.0),
    ];
    let mut blocks = Vec::new();
    for (index, (label, line, side, count, room)) in cases.into_iter().enumerate() {
        let n = index + 5;
        let note = document.add_note(Note::new(
            NoteKind::Footnote,
            [paragraph(
                note_style,
                single.clone(),
                vec![
                    Inline::note_number(note_mark),
                    Inline::text(format!(" Footnote {}, one line.", index + 1), note_style),
                ],
            )],
        ));
        let mut inlines = vec![
            Inline::text(
                format!("Case {n:02}: {label}; line 2's text ends 1 pt {side} the footnotes"),
                style,
            ),
            Inline::note_reference(note, false, mark),
        ];
        for k in 1..count {
            inlines.push(Inline::line_break(BreakClear::None, style));
            inlines.push(Inline::text(format!("Case {n:02} filler line {k}"), style));
        }
        let first = exact(20.0).with_page_break_before(index > 0);
        blocks.push(paragraph(style, first, inlines));
        blocks.push(paragraph(style, exact(room / 20.0), Vec::new()));
        let spaced = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(line / 240.0)))
            .with_widow_control(false);
        let case = format!("Case {n:02} {label}");
        blocks.push(paragraph(
            style,
            spaced,
            vec![
                Inline::text(format!("{case}, line 1"), style),
                Inline::line_break(BreakClear::None, style),
                Inline::text(format!("{case}, line 2"), style),
            ],
        ));
        blocks.push(paragraph(
            style,
            exact(20.0),
            vec![Inline::text(
                format!("Case {n:02}: the paragraph after"),
                style,
            )],
        ));
    }
    document.add_section(
        Section::new(a4())
            .with_footnotes(NoteProps::footnotes())
            .with_blocks(blocks),
    );
    document
}

/// The baseline of the first glyph run on `page` whose text holds `word`, in points from
/// the page's top.
fn baseline_of(page: &fuzzing::PageDump, word: &str) -> Option<f64> {
    page.text()
        .lines()
        .filter(|line| line.starts_with("glyphs ") && line.contains(word))
        .find_map(|line| {
            let at = line.split_whitespace().find(|word| word.starts_with('@'))?;
            let (_, y) = at.trim_start_matches('@').split_once(',')?;
            y.parse::<f64>().ok().map(|twips| twips / 20.0)
        })
}

#[test]
fn a_line_whose_spacing_reaches_over_the_footnotes_stays_or_moves_as_word_does() -> TestResult {
    // #717: the second line of each case goes on the page of its note where Word puts it
    // there (cases 05 and 07 before Word 2013, the room its spacing adds reaching over the
    // note) and to the next page where Word moves it; and the notes stay at the bottom of
    // the body, as all four of Word's do, at 759.9 pt in every mode.
    let book = book()?;
    let modes = [
        (CompatMode::Word2003, "-11"),
        (CompatMode::Word2007, "-12"),
        (CompatMode::Word2010, "-14"),
        (CompatMode::Word2013, ""),
    ];
    for (mode, suffix) in modes {
        let laid = fuzzing::paginate(&book, &line_multiple_foot(mode), 20)?;
        let word = word_lines(&format!("E-line-multiple-foot{suffix}"))?;
        let page_of = |start: &str| {
            word.iter()
                .find(|line| line.text.starts_with(start))
                .map(|line| line.page)
                .ok_or(format!("no line {start:?} in Word's render"))
        };
        let mut notes = Vec::new();
        for (index, n) in (5..=8).enumerate() {
            let label = if n < 7 {
                "spaced 3 lines (w:line 720)"
            } else {
                "spaced 1.15 lines (w:line 276)"
            };
            let moves = page_of(&format!("Case {n:02} {label}, line 2"))?
                != page_of(&format!("Case {n:02}:"))?;
            // The page of the case's note, and of its spaced paragraph's second line.
            let spaced = 4 * index + 2;
            let ours = |line: usize| {
                laid.pages().iter().position(|page| {
                    page.fragments().iter().any(|fragment| {
                        fragment.paragraph() == spaced && fragment.lines().contains(&line)
                    })
                })
            };
            assert_eq!(
                ours(1) != ours(0),
                moves,
                "{mode:?}, case {n:02}: Word moves line 2: {moves}"
            );
            let page = laid
                .pages()
                .get(ours(0).ok_or("no first line")?)
                .ok_or("no page")?;
            notes.push(baseline_of(page, "Footnote").ok_or("no footnote on the page")?);
        }
        let first = notes.first().copied().unwrap_or_default();
        assert!(
            notes.iter().all(|note| (note - first).abs() < GRID),
            "{mode:?}: the notes of cases 05 to 08 at {notes:?}, where Word has them all at one height"
        );
    }
    Ok(())
}

/// A document built from `seed`: up to three sections of random starts, page heights and
/// numbering, each of up to five random paragraphs (`random_paragraph`) kept with the
/// next, kept together, with or without widow control, with page breaks before, a `PAGE`
/// field, some of them in tables (`in_table`, `random_table`), with floating tables between
/// them (`floating_table`); headers and footers of random paragraphs and page
/// fields, some with a floating table, a title page and even-page headers some of the time. The `PAGE` fields send
/// paragraphs that land on another page through their layout again, which `check_pages`
/// checks as any other layout; what number they draw, the unit tests of `pages.rs` check.
fn random_document(seed: u64) -> Document {
    use officewright_layout::ir::{
        DocumentSettings, Field, FieldKind, HeaderFooterSet, PageNumbering, SectionStart,
    };

    let mut state = seed
        .wrapping_mul(2862933555777941757)
        .wrapping_add(3037000493);
    let mut next = move |below: u64| {
        state = state
            .wrapping_mul(2862933555777941757)
            .wrapping_add(3037000493);
        (state >> 33) % below.max(1)
    };
    let starts = [
        SectionStart::NextPage,
        SectionStart::Continuous,
        SectionStart::EvenPage,
        SectionStart::OddPage,
        SectionStart::NextColumn,
    ];
    let mut document =
        Document::new(DocumentSettings::default().with_even_and_odd_headers(next(2) == 0));
    for section in 0..1 + next(3) {
        let mut blocks = Vec::new();
        let mut width = 100.0;
        for index in 0..1 + next(5) {
            let (paragraph, column) =
                random_paragraph(seed * 31 + section * 7 + index, &mut document);
            if index == 0 {
                width = column;
            }
            let props = paragraph
                .props()
                .clone()
                .with_keep_next(next(3) == 0)
                .with_keep_lines(next(4) == 0)
                .with_widow_control(next(4) != 0)
                .with_page_break_before(next(6) == 0);
            // A page number in some, laid out again when the paragraph lands elsewhere.
            let mut inlines = paragraph.inlines().to_vec();
            if next(4) == 0 {
                let at = next(inlines.len() as u64 + 1) as usize;
                let field = Inline::Field(Field::new(FieldKind::Page, paragraph.mark()));
                inlines.insert(at.min(inlines.len()), field);
            }
            let block: Block = paragraph.with_props(props).with_inlines(inlines).into();
            blocks.push(match next(6) {
                0 => in_table(block),
                1 => random_table(&block, &mut next),
                _ => block,
            });
            // Floating tables before some, or at the end of the section, some of them of the
            // paragraph's text, the others small.
            for _ in 0..next(8).saturating_sub(5) {
                let table = match next(3) {
                    0 => blocks.last().cloned(),
                    _ => None,
                };
                let style = document.add_run_style(RunStyle::default().with_size(Pt(8.0)));
                let small = self::paragraph(style, exact(0.0), vec![Inline::text("A", style)]);
                blocks.push(floating_table(table.unwrap_or(small), &mut next));
            }
        }
        let height = 10.0 + next(300) as f64;
        let setup = PageSetup::new(PageSize::new(Pt(width + 20.0), Pt(height + 20.0)))
            .with_margins(
                Margins::default()
                    .with_top(Pt(10.0))
                    .with_bottom(Pt(10.0))
                    .with_left(Pt(10.0))
                    .with_right(Pt(10.0)),
            );
        // A header and a footer: a random paragraph, or a page field, or nothing.
        let mut frame = |document: &mut Document, salt: u64| -> Vec<Block> {
            match next(3) {
                0 => Vec::new(),
                1 => {
                    let (paragraph, _) = random_paragraph(seed * 131 + salt, document);
                    let block: Block = paragraph.into();
                    match next(2) {
                        0 => vec![block],
                        _ => vec![floating_table(block.clone(), &mut next), block],
                    }
                }
                _ => {
                    let style = document.add_run_style(
                        RunStyle::default()
                            .with_fonts(RunFonts::new("Calibri"))
                            .with_size(Pt(1.0 + next(30) as f64)),
                    );
                    let kinds = [
                        FieldKind::Page,
                        FieldKind::NumPages,
                        FieldKind::SectionPages,
                    ];
                    let fields = kinds
                        .into_iter()
                        .map(|kind| Inline::Field(Field::new(kind, style)));
                    vec![paragraph(
                        style,
                        ParagraphProps::default(),
                        fields.collect(),
                    )]
                }
            }
        };
        let header = frame(&mut document, section * 2 + 1);
        let footer = frame(&mut document, section * 2 + 2);
        let first = frame(&mut document, section * 2 + 3);
        let numbering = if next(4) == 0 {
            PageNumbering::default().with_start(Some(next(5) as u32))
        } else {
            PageNumbering::default()
        };
        document.add_section(
            Section::new(setup)
                .with_headers(
                    HeaderFooterSet::default()
                        .with_primary(header.clone())
                        .with_even(footer.clone())
                        .with_first(first),
                )
                .with_footers(
                    HeaderFooterSet::default()
                        .with_primary(footer)
                        .with_even(header),
                )
                .with_title_page(next(2) == 0)
                .with_start(
                    starts
                        .get(next(starts.len() as u64) as usize)
                        .copied()
                        .unwrap_or(SectionStart::NextPage),
                )
                .with_page_numbering(numbering)
                .with_blocks(blocks),
        );
    }
    document
}

#[test]
fn every_document_on_pages_keeps_what_the_painter_relies_on() -> TestResult {
    let book = book()?;
    for seed in 0..500 {
        let document = random_document(seed);
        fuzzing::check_pages(&book, &document, 512)
            .map_err(|problem| format!("seed {seed}: {problem}"))?;
    }
    Ok(())
}

#[test]
fn text_taller_than_its_row_of_exact_height_is_drawn_inside_a_clip() -> TestResult {
    // A row exactly 30 pt high whose cell holds three lines of 20 pt: they are drawn inside
    // a clip to the cell's box, which ends before the row after it.
    let book = book()?;
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(10.0)),
    );
    let line = |text: &str| paragraph(style, exact(0.0), vec![Inline::text(text, style)]);
    let table = Table::default().with_grid([Pt(100.0)]).with_rows(vec![
        Row::default()
            .with_cells(vec![Cell::default().with_blocks(vec![
                line("Cut"),
                line("Cut"),
                line("Cut"),
            ])])
            .with_height(officewright_layout::ir::RowHeight::Exact(Pt(30.0))),
        Row::default().with_cells(vec![Cell::default().with_blocks(vec![line("Next")])]),
    ]);
    document.add_section(Section::new(a4()).with_blocks(vec![table.into()]));
    fuzzing::check_pages(&book, &document, 5)?;
    let laid = fuzzing::paginate(&book, &document, 5)?;
    let page = laid.pages().first().ok_or("no page")?;
    let kinds: Vec<&str> = page
        .text()
        .lines()
        .filter_map(|line| {
            if line.starts_with("clip @") {
                Some("clip")
            } else if line == "end clip" {
                Some("end")
            } else if line.starts_with("glyphs ") && line.contains("\"Cut\"") {
                Some("Cut")
            } else if line.starts_with("glyphs ") && line.contains("\"Next\"") {
                Some("Next")
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        kinds,
        ["clip", "Cut", "Cut", "Cut", "end", "Next"],
        "{}",
        page.text()
    );
    // The clip is where the row is on the page: from the body's top, 72 pt down, 30 pt
    // high.
    let clip = page
        .text()
        .lines()
        .find(|line| line.starts_with("clip @"))
        .ok_or("no clip")?;
    assert!(clip.contains(",1440 ") && clip.ends_with("x600"), "{clip}");
    Ok(())
}

#[test]
fn a_table_cut_over_more_pages_than_allowed_counts_by_its_pieces() -> TestResult {
    // The page check lets a document past `max_pages` through only when its lines could
    // take that many pages. A table of one row whose cell holds 100 lines is cut over 13
    // pages of eight lines: past 5 pages, it counts by the lines of its cells, not as one
    // band.
    let book = book()?;
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(10.0)),
    );
    let cell = Cell::default().with_blocks(
        (0..100)
            .map(|_| paragraph(style, exact(0.0), vec![Inline::text("A", style)]))
            .collect::<Vec<_>>(),
    );
    let table = Table::default()
        .with_grid([Pt(100.0)])
        .with_rows(vec![Row::default().with_cells(vec![cell])]);
    let setup = PageSetup::new(PageSize::new(Pt(200.0), Pt(180.0))).with_margins(
        Margins::default()
            .with_top(Pt(10.0))
            .with_bottom(Pt(10.0))
            .with_left(Pt(10.0))
            .with_right(Pt(10.0)),
    );
    document.add_section(Section::new(setup).with_blocks(vec![table.into()]));
    fuzzing::check_pages(&book, &document, 5)?;
    Ok(())
}

#[test]
fn a_chain_that_moves_draws_its_leaders_once() -> TestResult {
    use officewright_layout::ir::{TabLeader, TabStop};

    // 14 lines of 130 dot-leader tabs at 1 pt and 43 %, whose period stands on Word's
    // smallest grid pitch of 0.12 pt (about 165,000 glyphs, under the document's bound of
    // 262,144), kept together and with a paragraph that does not fit: both move to the
    // next page, and the leaders drawn on the first try are not counted against the
    // bound again.
    let book = book()?;
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Liberation Sans"))
            .with_size(Pt(1.0))
            .with_scale(43),
    );
    let stops = (1..=130).map(|stop| {
        TabStop::default()
            .with_position(Pt(f64::from(stop) * 11.0))
            .with_leader(TabLeader::Dot)
    });
    let mut leaders = Vec::new();
    for line in 0..14 {
        if line > 0 {
            leaders.push(Inline::line_break(BreakClear::None, style));
        }
        leaders.push(Inline::text("A", style));
        leaders.extend((0..130).map(|_| Inline::tab(style)));
    }
    let mut blocks: Vec<Block> = (0..57)
        .map(|_| paragraph(style, exact(0.0), vec![Inline::text("A", style)]))
        .collect();
    blocks.push(paragraph(
        style,
        exact(0.0)
            .with_keep_next(true)
            .with_keep_lines(true)
            .with_tabs(stops),
        leaders,
    ));
    let three = vec![
        Inline::text("A", style),
        Inline::line_break(BreakClear::None, style),
        Inline::text("A", style),
        Inline::line_break(BreakClear::None, style),
        Inline::text("A", style),
    ];
    blocks.push(paragraph(style, exact(0.0).with_keep_lines(true), three));
    // A body 1440 pt high and wide: 72 lines of 20 pt. The 57 lines and the 14 fit, the
    // three after them do not.
    let setup = PageSetup::new(PageSize::new(Pt(1584.0), Pt(1584.0)));
    document.add_section(Section::new(setup).with_blocks(blocks));
    let laid = fuzzing::paginate(&book, &document, 100)?;
    let second = laid.pages().get(1).ok_or("no second page")?;
    assert_eq!(second.fragments().first().map(|f| f.paragraph()), Some(57));
    let glyphs: usize = second
        .text()
        .lines()
        // A dot leader's glyphs stand for its periods.
        .filter(|line| {
            line.starts_with("glyphs")
                && line
                    .split('"')
                    .nth(1)
                    .is_some_and(|text| !text.is_empty() && text.chars().all(|ch| ch == '.'))
        })
        .map(|line| {
            line.split(' ')
                .filter(|word| word.contains('@') && !word.starts_with('@'))
                .count()
        })
        .sum();
    assert!(glyphs > 150_000, "{glyphs}");
    assert!(
        !laid
            .report()
            .entries()
            .iter()
            .any(|entry| entry.message().contains("tab leader")),
        "{:?}",
        laid.report()
    );
    Ok(())
}

#[test]
fn a_paragraph_s_border_takes_its_width_and_space_as_word_draws_them() -> TestResult {
    use officewright_layout::ir::{BorderStyle, ParagraphBorders};

    // #597: Word's reference of `E-cut-lines-text`: between "Part A", a paragraph of a
    // border 1 pt from its text, and "Part B", in Calibri 11 pt. The lines go as far apart
    // as a line and the border's room: its width and its space, each rounded down to Word's
    // grid of 1/600 in.
    let book = book()?;
    let word = word_lines("E-cut-lines-text")?;
    let top = |text: &str| -> TestResult<f64> {
        Ok(word
            .iter()
            .find(|line| line.text.starts_with(text))
            .ok_or_else(|| format!("no line {text:?}"))?
            .top)
    };
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Calibri"))
            .with_size(Pt(11.0))
            .with_size_complex_script(Pt(11.0)),
    );
    let border = |style: BorderStyle, width: f64| {
        Border::default()
            .with_style(style)
            .with_width(Pt(width))
            .with_space(Pt(1.0))
    };
    // The case, the line of Word's that the border follows or precedes, the next one, and
    // the borders of the paragraph between.
    let cases = [
        (
            "case 01",
            ("Cut line single", "Part B of case 01"),
            ParagraphBorders::default().with_bottom(Some(border(BorderStyle::Single, 0.5))),
        ),
        (
            "case 02",
            ("Cut line thick", "Part B of case 02"),
            ParagraphBorders::default().with_bottom(Some(border(BorderStyle::Thick, 1.5))),
        ),
        (
            "case 04",
            ("Cut line dashed", "Part B of case 04"),
            ParagraphBorders::default().with_bottom(Some(border(BorderStyle::Dashed, 0.5))),
        ),
        (
            "case 06",
            ("Cut line dashSmallGap", "Part B of case 06"),
            ParagraphBorders::default().with_bottom(Some(border(BorderStyle::DashSmallGap, 0.5))),
        ),
        (
            "case 07",
            ("Part A of case 07", "Cut line on top"),
            ParagraphBorders::default(),
        ),
    ];
    for (case, (from, to), borders) in cases {
        let pitch = top(to)? - top(from)?;
        let bordered = ParagraphProps::default().with_borders(borders);
        let on_top = ParagraphProps::default().with_borders(
            ParagraphBorders::default().with_top(Some(border(BorderStyle::Single, 0.5))),
        );
        let (first, second) = if case == "case 07" {
            (ParagraphProps::default(), on_top)
        } else {
            (bordered, ParagraphProps::default())
        };
        let blocks = vec![
            paragraph(style, first, vec![Inline::text("Cut line", style)]),
            paragraph(style, second, vec![Inline::text("Part B", style)]),
        ];
        let mut document = document.clone();
        document.add_section(Section::new(a4()).with_blocks(blocks));
        let laid = fuzzing::paginate(&book, &document, 10)?;
        let page = laid.pages().first().ok_or("no page")?;
        let tops: Vec<f64> = page.fragments().iter().map(|f| f.top()).collect();
        let [a, b] = tops[..] else {
            return Err(format!("{case}: fragments {tops:?}").into());
        };
        let ours = b - a;
        assert!(
            (ours - pitch).abs() <= GRID,
            "{case}: {ours} pt, Word's {pitch} pt"
        );
    }
    Ok(())
}
