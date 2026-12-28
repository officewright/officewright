//! The translation into the layout IR: [`Document::to_layout_ir`].

use officewright_layout::ir;
use officewright_layout::{ReportEntry, ReportKind};

use super::*;

/// The translation of a document, which must be valid IR.
pub(super) fn translate(document: &Document) -> Translation {
    let translation = document.to_layout_ir();
    if let Err(err) = translation.document().validate() {
        panic!("not valid: {err}");
    }
    translation
}

/// The paragraphs of the first section.
pub(super) fn paragraphs(translation: &Translation) -> Vec<&ir::Paragraph> {
    translation.document().sections()[0]
        .blocks()
        .iter()
        .map(|block| match block {
            ir::Block::Paragraph(paragraph) => paragraph,
            other => panic!("not a paragraph: {other:?}"),
        })
        .collect()
}

#[test]
fn shares_paragraph_properties_and_font_names_between_items_that_repeat_them() {
    // Issue #275: equal properties of many paragraphs, and the font name of many symbols
    // and run styles, are one value each in the IR.
    let tabs: String = (1..=64)
        .map(|n| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, 100 * n))
        .collect();
    let styles = (
        "styles",
        "styles.xml",
        format!(
            r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:tabs>{tabs}</w:tabs></w:pPr></w:style></w:styles>"#
        ),
    );
    // First four paragraphs that differ from the rest only in what the fingerprint once
    // left out: line spacing, keeping with the next, shading, a border (review of #390).
    let differing = [
        r#"<w:spacing w:line="300" w:lineRule="auto"/>"#,
        "<w:keepNext/>",
        r#"<w:shd w:val="clear" w:color="auto" w:fill="FF0000"/>"#,
        r#"<w:pBdr><w:top w:val="single" w:sz="4" w:space="1" w:color="000000"/></w:pBdr>"#,
    ]
    .map(|p_pr| format!("<w:p><w:pPr>{p_pr}</w:pPr></w:p>"))
    .concat();
    let body = format!(
        "{differing}{}{}",
        r#"<w:p><w:r><w:sym w:font="Wingdings" w:char="F04A"/></w:r></w:p>"#.repeat(500),
        r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Wingdings"/><w:b/></w:rPr><w:t>x</w:t></w:r></w:p>"#
    );
    super::super::layout::WORK.set(super::super::layout::Work::default());
    let translation = translate(&with_parts(&body, &[styles]));
    let found = paragraphs(&translation);
    let found = &found[4..];
    assert_eq!(found.len(), 501);
    // Two sets of properties: the 500 plain paragraphs share one.
    assert!(
        found[..500]
            .iter()
            .all(|p| std::ptr::eq(p.props(), found[0].props()))
    );
    assert!(!std::ptr::eq(found[500].props(), found[0].props()));
    assert_eq!(found[0].props().tabs().len(), 64);
    assert_eq!(super::super::layout::WORK.get().paragraph_props, 2 + 4);
    // Every symbol's font, and the run style's, is one name.
    let mut names: Vec<&std::sync::Arc<str>> = Vec::new();
    for paragraph in &found[..500] {
        for inline in paragraph.inlines() {
            if let ir::Inline::Symbol { font, .. } = inline {
                names.push(font);
            }
        }
    }
    assert_eq!(names.len(), 500);
    assert!(
        names
            .iter()
            .all(|name| std::sync::Arc::ptr_eq(name, names[0]))
    );
    let style = found[500]
        .inlines()
        .iter()
        .find_map(|inline| match inline {
            ir::Inline::Text { style, .. } => Some(*style),
            _ => None,
        })
        .unwrap();
    let ascii = translation
        .document()
        .run_style(style)
        .unwrap()
        .fonts()
        .ascii();
    assert!(std::ptr::eq(ascii, &**names[0]));
}

#[test]
fn converts_line_units_on_a_document_grid_by_its_pitch_and_bounds_units() {
    // On a grid of lines a line is the grid's pitch, 18 pt here, and the points written
    // beside the lines do not count (#761: Word's renders of E-paragraph-units-line-grid
    // and E-paragraph-units-grids). A grid of lines does not change characters.
    let body = r#"<w:p><w:pPr><w:spacing w:before="300" w:beforeLines="100"/><w:ind w:leftChars="100"/></w:pPr></w:p><w:sectPr><w:docGrid w:type="lines" w:linePitch="360"/></w:sectPr>"#;
    let listed = |translation: &Translation| {
        translation.left_out().iter().any(|entry| {
            entry.message() == "spacing in line units on a document grid keeps its value in points"
        })
    };
    let translation = translate(&with_parts(body, &[]));
    let props = paragraphs(&translation)[0].props();
    assert_eq!(props.spacing().before(), Pt(18.0));
    assert_eq!(props.indent().start(), Pt(11.0));
    assert!(!listed(&translation), "{:?}", translation.left_out());
    // A grid without a pitch keeps the points, 15 pt beside a line, and that is listed.
    let unpitched = body.replace(r#" w:linePitch="360""#, "");
    let translation = translate(&with_parts(&unpitched, &[]));
    assert_eq!(
        paragraphs(&translation)[0].props().spacing().before(),
        Pt(15.0)
    );
    assert!(listed(&translation), "{:?}", translation.left_out());
    // The end indent in characters and the spacing after in lines are converted as the
    // others are, and a section without a grid after one with a grid has lines of 12 pt
    // again (from the review of #448).
    let body = r#"<w:p><w:pPr><w:sectPr><w:docGrid w:type="lines" w:linePitch="360"/></w:sectPr></w:pPr></w:p><w:p><w:pPr><w:spacing w:after="0" w:afterLines="50" w:beforeLines="100"/><w:ind w:right="0" w:rightChars="200"/></w:pPr></w:p><w:sectPr/>"#;
    let translation = translate(&with_parts(body, &[]));
    let ir::Block::Paragraph(second) = &translation.document().sections()[1].blocks()[0] else {
        panic!("a paragraph");
    };
    let props = second.props();
    assert_eq!(props.spacing().before(), Pt(12.0));
    assert_eq!(props.spacing().after(), Pt(6.0));
    assert_eq!(props.indent().end(), Pt(22.0));
    // Values in units from a file stay within what lengths in points may be, and space
    // is never negative: the IR validates.
    let body = r#"<w:p><w:pPr><w:spacing w:beforeLines="-500" w:afterLines="9223372036854775807"/><w:ind w:leftChars="9223372036854775807" w:hangingChars="9223372036854775807"/></w:pPr></w:p>"#;
    let translation = translate(&with_parts(body, &[]));
    translation.document().validate().unwrap();
    let props = paragraphs(&translation)[0].props();
    assert_eq!(props.spacing().before(), Pt(0.0));
    let bound = f64::from(i32::MAX) / 20.0;
    assert!(props.spacing().after().0 <= bound);
    assert!(props.indent().start().0 <= bound);
    assert!(props.indent().first_line().0 >= -bound);
    // A character of a first-line indent is the paragraph mark's size in a paragraph without
    // text: two of a 16 pt mark are 32 pt. The grid
    // Word writes into every document, of the default type, is no grid: a line is 12 pt
    // there.
    let body = r#"<w:p><w:pPr><w:spacing w:beforeLines="100"/><w:ind w:firstLineChars="200"/><w:rPr><w:sz w:val="32"/></w:rPr></w:pPr></w:p><w:sectPr><w:docGrid w:linePitch="360"/></w:sectPr>"#;
    let translation = translate(&with_parts(body, &[]));
    let props = paragraphs(&translation)[0].props();
    assert_eq!(props.indent().first_line(), Pt(32.0));
    assert_eq!(props.spacing().before(), Pt(12.0));
    let typed = body.replace(r#"<w:docGrid "#, r#"<w:docGrid w:type="default" "#);
    let translation = translate(&with_parts(&typed, &[]));
    assert_eq!(
        paragraphs(&translation)[0].props().spacing().before(),
        Pt(12.0)
    );
}

/// An inline, briefly; fields with their results.
pub(super) fn describe(inline: &ir::Inline) -> String {
    match inline {
        ir::Inline::Text { text, .. } => format!("text {text}"),
        ir::Inline::Tab { .. } => "tab".to_owned(),
        ir::Inline::PositionTab { tab, .. } => format!(
            "position tab {:?} {:?} {:?}",
            tab.alignment(),
            tab.base(),
            tab.leader()
        ),
        ir::Inline::Break { kind, .. } => format!("break {kind:?}"),
        ir::Inline::Symbol { font, code, .. } => format!("symbol {font} {code:04X}"),
        ir::Inline::SoftHyphen { .. } => "soft hyphen".to_owned(),
        ir::Inline::NoBreakHyphen { .. } => "no-break hyphen".to_owned(),
        ir::Inline::CheckBox { checked, size, .. } => {
            let size = size.map_or("of its text".to_owned(), |size| format!("{} pt", size.0));
            format!(
                "check box {}, size {size}",
                if *checked { "on" } else { "off" }
            )
        }
        ir::Inline::Field(field) => {
            let result: Vec<String> = field.result().iter().map(describe).collect();
            format!(
                "field {:?} {:?} [{}]",
                field.kind(),
                field.format(),
                result.join(", ")
            )
        }
        other => format!("{other:?}"),
    }
}

/// The inlines of each paragraph of the first section, briefly.
pub(super) fn contents(translation: &Translation) -> Vec<Vec<String>> {
    paragraphs(translation)
        .into_iter()
        .map(|paragraph| paragraph.inlines().iter().map(describe).collect())
        .collect()
}

fn style_of(inline: &ir::Inline) -> ir::RunStyleId {
    match inline {
        ir::Inline::Text { style, .. } => *style,
        other => panic!("not text: {other:?}"),
    }
}

#[test]
fn measures_start_and_end_indents_in_characters_of_normal_s_size() {
    // Word's render of word-rules/E-paragraph-units-sizes.docx: w:leftChars 300 starts the
    // first line at 33 pt, three characters of Normal's 11 pt, in a paragraph style of
    // 14 pt (cases 01 and 04) as in Normal, whatever the mark's size (#696). In a paragraph
    // without text, a first-line or hanging indent in characters takes the paragraph mark's
    // size (#761).
    let styles = |normal: &str| {
        format!(
            r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/>{normal}</w:style><w:style w:type="paragraph" w:styleId="Size14"><w:name w:val="Size14"/><w:basedOn w:val="Normal"/><w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr></w:style></w:styles>"#
        )
    };
    let indent = |normal: &str, paragraph: &str| {
        let body = format!("<w:p><w:pPr>{paragraph}</w:pPr></w:p>");
        let translation = translate(&with_parts(
            &body,
            &[("styles", "styles.xml", styles(normal))],
        ));
        let indent = paragraphs(&translation)[0].props().indent();
        (indent.start().0, indent.end().0, indent.first_line().0)
    };
    // In the style of 14 pt, and under a mark of 16 pt: characters of Normal's 11 pt.
    assert_eq!(
        indent(
            "",
            r#"<w:pStyle w:val="Size14"/><w:ind w:leftChars="300" w:rightChars="100"/>"#
        ),
        (33.0, 11.0, 0.0)
    );
    assert_eq!(
        indent(
            "",
            r#"<w:ind w:leftChars="300"/><w:rPr><w:sz w:val="32"/></w:rPr>"#
        ),
        (33.0, 0.0, 0.0)
    );
    // Normal's size is its w:sz, not its w:szCs: no render tells them apart, and this is
    // our choice.
    assert_eq!(
        indent(
            r#"<w:rPr><w:sz w:val="32"/><w:szCs w:val="40"/></w:rPr>"#,
            r#"<w:ind w:leftChars="100"/>"#
        ),
        (16.0, 0.0, 0.0)
    );
    // A hanging indent in characters in a paragraph without text takes the mark's size,
    // 16 pt under a mark of 16 pt, and starts the first line at the start indent in
    // characters: the others start that far past it. Beside a start indent in points, the
    // hanging keeps that start indent: our choice off a document grid, where on a grid of
    // characters Word drops it (#761).
    assert_eq!(
        indent(
            "",
            r#"<w:ind w:leftChars="200" w:hangingChars="100"/><w:rPr><w:sz w:val="32"/></w:rPr>"#
        ),
        (38.0, 0.0, -16.0)
    );
    assert_eq!(
        indent(
            "",
            r#"<w:ind w:leftChars="200" w:firstLineChars="100"/><w:rPr><w:sz w:val="32"/></w:rPr>"#
        ),
        (22.0, 0.0, 16.0)
    );
    assert_eq!(
        indent(
            "",
            r#"<w:ind w:left="720" w:hangingChars="100"/><w:rPr><w:sz w:val="32"/></w:rPr>"#
        ),
        (36.0, 0.0, -16.0)
    );
}

#[test]
fn measures_hanging_indents_by_the_text_and_characters_on_a_grid_by_its_pitch() {
    // #761. Off a grid, a hanging indent in characters takes the size of the paragraph's
    // first run with text, 14 pt here beside a mark of Normal's 11 pt
    // (E-paragraph-units-sizes, cases 01 to 04). On a grid of lines and characters with
    // w:charSpace 40960, every character is Normal's 11 pt and 10 pt, and a hanging indent in
    // characters beside a start indent in points starts the first line at the margin
    // (E-paragraph-units-char-grid, cases 01 and 02).
    let indent = |grid: &str, ind: &str| {
        let body = format!(
            r#"<w:p><w:pPr><w:ind {ind}/></w:pPr><w:r><w:rPr><w:sz w:val="28"/></w:rPr><w:t>Text</w:t></w:r></w:p>{grid}"#
        );
        let translation = translate(&with_parts(&body, &[]));
        let indent = paragraphs(&translation)[0].props().indent();
        (indent.start().0, indent.end().0, indent.first_line().0)
    };
    assert_eq!(
        indent("", r#"w:leftChars="300" w:hangingChars="100""#),
        (47.0, 0.0, -14.0)
    );
    assert_eq!(
        indent("", r#"w:left="1440" w:hangingChars="100""#),
        (72.0, 0.0, -14.0)
    );
    let chars = r#"<w:sectPr><w:docGrid w:type="linesAndChars" w:linePitch="360" w:charSpace="40960"/></w:sectPr>"#;
    assert_eq!(
        indent(
            chars,
            r#"w:left="1440" w:leftChars="200" w:rightChars="100""#
        ),
        (42.0, 21.0, 0.0)
    );
    assert_eq!(
        indent(
            chars,
            r#"w:left="1440" w:hanging="360" w:hangingChars="100""#
        ),
        (21.0, 0.0, -21.0)
    );
    // A grid of characters only, which no render shows, measures them alike; a grid of
    // lines does not.
    let snap = chars.replace("linesAndChars", "snapToChars");
    assert_eq!(indent(&snap, r#"w:leftChars="200""#), (42.0, 0.0, 0.0));
    let lines = chars.replace("linesAndChars", "lines");
    assert_eq!(indent(&lines, r#"w:leftChars="200""#), (22.0, 0.0, 0.0));
    // The first line's characters are the grid's too, not the text's 14 pt, and so is the
    // hanging indent beside a start indent in characters.
    assert_eq!(indent(chars, r#"w:firstLineChars="100""#), (0.0, 0.0, 21.0));
    assert_eq!(
        indent(chars, r#"w:leftChars="200" w:hangingChars="100""#),
        (63.0, 0.0, -21.0)
    );
    // Without a space of its own the grid's character is Normal's size; one narrower than
    // nothing has no width.
    let plain = chars.replace(r#" w:charSpace="40960""#, "");
    assert_eq!(indent(&plain, r#"w:leftChars="200""#), (22.0, 0.0, 0.0));
    let narrow = chars.replace("40960", "-409600");
    assert_eq!(indent(&narrow, r#"w:leftChars="200""#), (0.0, 0.0, 0.0));
}

#[test]
fn measures_first_line_and_hanging_indents_by_the_first_run_whose_text_shows() {
    // #761 and the review of #800. The run of 14 pt is the first whose text shows; the mark
    // is 11 pt.
    let run = |size: u32, content: &str| {
        format!(r#"<w:r><w:rPr><w:sz w:val="{size}"/></w:rPr>{content}</w:r>"#)
    };
    let first_line = |ind: &str, runs: &str| {
        let body = format!(r#"<w:p><w:pPr><w:ind {ind}/></w:pPr>{runs}</w:p>"#);
        let translation = translate(&with_parts(&body, &[]));
        paragraphs(&translation)[0].props().indent().first_line().0
    };
    let hanging = |runs: &str| first_line(r#"w:leftChars="300" w:hangingChars="100""#, runs);
    let text = run(28, "<w:t>Text</w:t>");
    let large = run(80, "<w:t>Large</w:t>");
    let tracked = r#"w:id="1" w:author="A" w:date="2026-01-01T00:00:00Z""#;
    assert_eq!(hanging(&format!("{text}{large}")), -14.0);
    // Runs before it whose text does not show.
    for before in [
        run(80, "<w:t></w:t>"),
        run(80, "<w:tab/>"),
        run(80, "<w:br/>"),
        format!("<w:moveFrom {tracked}>{large}</w:moveFrom>"),
        format!("<w:del {tracked}>{large}</w:del>"),
        large.replace("<w:sz ", "<w:vanish/><w:sz "),
    ] {
        assert_eq!(hanging(&format!("{before}{text}")), -14.0, "{before}");
    }
    // The run inside what its text is part of.
    for (open, close) in [
        (format!("<w:ins {tracked}>"), "</w:ins>"),
        (format!("<w:moveTo {tracked}>"), "</w:moveTo>"),
        (r#"<w:hyperlink w:anchor="a">"#.to_owned(), "</w:hyperlink>"),
        (
            "<w:sdt><w:sdtContent>".to_owned(),
            "</w:sdtContent></w:sdt>",
        ),
        (
            r#"<w:fldSimple w:instr="AUTHOR">"#.to_owned(),
            "</w:fldSimple>",
        ),
        (
            r#"<w:smartTag w:uri="urn:x" w:element="date">"#.to_owned(),
            "</w:smartTag>",
        ),
        (
            r#"<w:customXml w:uri="urn:x" w:element="date">"#.to_owned(),
            "</w:customXml>",
        ),
    ] {
        assert_eq!(
            hanging(&format!("{open}{text}{close}{large}")),
            -14.0,
            "{open}"
        );
    }
    // No text that shows: the mark's size.
    let hidden = large.replace("<w:sz ", "<w:vanish/><w:sz ");
    assert_eq!(hanging(&hidden), -11.0);
    // A first-line indent measures alike.
    assert_eq!(first_line(r#"w:firstLineChars="200""#, &text), 28.0);
}

#[test]
fn keeps_spacing_in_points_on_a_grid_whose_pitch_is_less_than_a_twip() {
    // From the review of #800: [MS-DOC] sprmSDyaLinePitch requires a pitch of at least one
    // twip, so 0 and less are no pitch, and the points count, as on a grid without one.
    let before = |pitch: &str, lines: i32| {
        let body = format!(
            r#"<w:p><w:pPr><w:spacing w:before="240" w:beforeLines="{lines}"/></w:pPr></w:p><w:sectPr><w:docGrid w:type="lines"{pitch}/></w:sectPr>"#
        );
        let translation = translate(&with_parts(&body, &[]));
        let listed = translation.left_out().iter().any(|entry| {
            entry.message() == "spacing in line units on a document grid keeps its value in points"
        });
        (
            paragraphs(&translation)[0].props().spacing().before(),
            listed,
        )
    };
    for pitch in ["", r#" w:linePitch="0""#, r#" w:linePitch="-360""#] {
        for lines in [100, -100] {
            assert_eq!(before(pitch, lines), (Pt(12.0), true), "{pitch} {lines}");
        }
    }
    assert_eq!(before(r#" w:linePitch="1""#, 100), (Pt(0.05), false));
    assert_eq!(before(r#" w:linePitch="360""#, 100), (Pt(18.0), false));
}

#[test]
fn measures_units_by_the_grid_of_the_section_they_are_in() {
    let paragraph = |section: &str| {
        format!(
            r#"<w:p><w:pPr><w:spacing w:beforeLines="100"/><w:ind w:leftChars="200"/>{section}</w:pPr></w:p>"#
        )
    };
    let grid = |attributes: &str| format!("<w:sectPr><w:docGrid {attributes}/></w:sectPr>");
    let body = [
        paragraph(&grid(
            r#"w:type="linesAndChars" w:linePitch="480" w:charSpace="40960""#,
        )),
        paragraph(&grid(r#"w:type="lines" w:linePitch="360""#)),
        paragraph(""),
        "<w:sectPr/>".to_owned(),
    ]
    .concat();
    let translation = translate(&with_parts(&body, &[]));
    let measured: Vec<(Pt, Pt)> = translation
        .document()
        .sections()
        .iter()
        .flat_map(|section| section.blocks())
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => {
                let props = paragraph.props();
                Some((props.spacing().before(), props.indent().start()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        measured,
        [
            (Pt(24.0), Pt(42.0)),
            (Pt(18.0), Pt(22.0)),
            (Pt(12.0), Pt(22.0)),
        ]
    );
}

#[test]
fn translates_text_tabs_breaks_symbols_and_hyphens() {
    let document = open(
        r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="Arial"/></w:rPr><w:t>a	b</w:t><w:tab/><w:br/><w:br w:type="page"/><w:br w:type="column"/><w:br w:clear="all"/><w:cr/><w:sym w:font="Wingdings" w:char="F0FC"/><w:sym w:char="F020"/><w:softHyphen/><w:noBreakHyphen/><w:t xml:space="preserve">c&#x85;d&#10;e</w:t></w:r></w:p>"#,
    );
    let translation = translate(&document);
    assert_eq!(
        contents(&translation),
        [[
            "text a",
            "tab",
            "text b",
            "tab",
            "break Line(None)",
            "break Page",
            "break Column",
            "break Line(All)",
            "break Line(None)",
            "symbol Wingdings F0FC",
            // A symbol without a font is in the run's font.
            "symbol Arial F020",
            "soft hyphen",
            "no-break hyphen",
            // Control characters are not IR text: a line feed is a space, others go.
            "text cd e",
        ]]
    );
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn gives_each_distinct_run_format_one_run_style() {
    let styles = [
        format::defaults(r#"<w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="SimSun" w:cs="Arial"/><w:sz w:val="22"/><w:lang w:val="en-GB" w:eastAsia="zh-CN"/>"#),
        format::style("character", "Strong", None, "<w:b/>"),
    ]
    .concat();
    let runs = [
        "",
        r#"<w:rStyle w:val="Strong"/>"#,
        "<w:b/>",
        r#"<w:color w:val="FF0000"/><w:u w:val="double" w:color="00FF00"/><w:highlight w:val="darkCyan"/><w:vertAlign w:val="superscript"/><w:w w:val="80"/><w:spacing w:val="20"/><w:kern w:val="24"/><w:caps/><w:vanish/><w:shd w:val="pct20" w:color="0000FF" w:fill="FFFF00"/>"#,
        // A shading of pattern nil is no shading at all, not even its fill.
        r#"<w:shd w:val="nil" w:fill="FFFF00"/>"#,
    ];
    let body = format::paragraph("", &runs).repeat(2);
    let fonts = format!(
        r#"<w:fonts xmlns:w="{W}"><w:font w:name="SimSun"><w:charset w:val="86"/></w:font></w:fonts>"#
    );
    let document = with_parts(
        &body,
        &[
            (
                "styles",
                "styles.xml",
                format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#),
            ),
            ("fontTable", "fontTable.xml", fonts),
        ],
    );
    let translation = translate(&document);
    let ir = translation.document();
    let ids: Vec<ir::RunStyleId> = paragraphs(&translation)
        .iter()
        .flat_map(|paragraph| paragraph.inlines().iter().map(style_of))
        .collect();
    // Three run styles for five formats: the run in the bold character style and the bold
    // run differ only in the style they name, which the IR does not keep, and the nil
    // shading is no shading, as in the plain run. The second paragraph repeats the first's
    // styles.
    assert_eq!((ids[1], ids[4]), (ids[2], ids[0]));
    assert!(ids[0] != ids[1] && ids[1] != ids[3] && ids[0] != ids[3]);
    assert_eq!(&ids[..5], &ids[5..]);
    assert_eq!(ir.run_style(ids[4]).unwrap().shading(), None);
    assert!(ir.run_style(ids[2]).unwrap().bold());

    let plain = ir.run_style(ids[0]).unwrap();
    assert_eq!(plain.fonts().ascii(), "Arial");
    assert_eq!(plain.fonts().east_asia(), "SimSun");
    assert_eq!(
        plain.fonts().east_asia_charset(),
        ir::EastAsiaCharset::Gb2312
    );
    assert_eq!(plain.size(), Pt(11.0));
    assert_eq!(plain.language().latin(), Some("en-GB"));
    assert_eq!(plain.language().east_asia(), Some("zh-CN"));
    assert!(!plain.bold());
    assert!(ir.run_style(ids[1]).unwrap().bold());

    let rich = ir.run_style(ids[3]).unwrap();
    let rgb =
        |red, green, blue| ir::ColorValue::Rgb(officewright_core::Color::rgb(red, green, blue));
    assert_eq!(rich.color(), rgb(255, 0, 0));
    assert_eq!(
        rich.underline(),
        Some(
            ir::Underline::default()
                .with_kind(ir::UnderlineKind::Double)
                .with_color(rgb(0, 255, 0))
        )
    );
    assert_eq!(
        rich.highlight(),
        Some(officewright_core::Color::rgb(0, 0x80, 0x80))
    );
    assert_eq!(rich.vertical(), ir::VerticalPosition::Superscript);
    assert_eq!(rich.scale(), 80);
    assert_eq!(rich.letter_spacing(), Pt(1.0));
    assert_eq!(rich.kern_min(), Some(Pt(12.0)));
    assert!(rich.caps() && rich.hidden());
    // Without ligatures in the defaults, none; contextual alternates off.
    assert_eq!(rich.ligatures(), ir::Ligatures::default());
    assert!(!rich.contextual_alternates());
    assert_eq!(
        rich.shading(),
        Some(
            ir::Shading::default()
                .with_pattern(ir::ShadingPattern::Percent20)
                .with_color(rgb(0, 0, 255))
                .with_fill(rgb(255, 255, 0))
        )
    );
}

#[test]
fn cuts_font_names_no_font_has() {
    let name = "N".repeat(300);
    let document = open(&format!(
        r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="{name}"/></w:rPr><w:t>x</w:t></w:r></w:p>"#
    ));
    let translation = translate(&document);
    let style = style_of(&paragraphs(&translation)[0].inlines()[0]);
    let fonts = translation
        .document()
        .run_style(style)
        .unwrap()
        .fonts()
        .clone();
    assert_eq!(fonts.ascii(), "N".repeat(256));
    let messages: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(messages, ["a font name of more than 256 bytes is cut"]);
    // The cut counts bytes and falls at the end of a character: 85 characters of three
    // bytes each.
    let document = open(&format!(
        r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="{}"/></w:rPr><w:t>x</w:t></w:r></w:p>"#,
        "€".repeat(200)
    ));
    let translation = translate(&document);
    let style = style_of(&paragraphs(&translation)[0].inlines()[0]);
    let ascii = translation
        .document()
        .run_style(style)
        .unwrap()
        .fonts()
        .ascii()
        .to_owned();
    assert_eq!(ascii, "€".repeat(85));
}

#[test]
fn shares_run_styles_among_many_runs_with_bounded_work() {
    // 2,000 runs of 1,000 distinct sizes: one style per size, and each repetition finds
    // its style again.
    let runs: String = (0..2000)
        .map(|n| {
            format!(
                r#"<w:r><w:rPr><w:sz w:val="{}"/></w:rPr><w:t>x</w:t></w:r>"#,
                2 + n % 1000
            )
        })
        .collect();
    let document = open(&format!("<w:p>{runs}</w:p>"));
    let translation = translate(&document);
    let ids: Vec<ir::RunStyleId> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(style_of)
        .collect();
    for (n, id) in ids.iter().enumerate() {
        assert_eq!(*id, ids[n % 1000], "run {n}");
    }
    assert_ne!(ids[0], ids[1]);
}

/// A complex field: its beginning, instruction, separator, result runs and end.
fn field(instruction: &str, result: &str) -> String {
    format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve">{instruction}</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{result}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#
    )
}

fn text_run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

#[test]
fn assembles_fields_with_their_results() {
    let nested = [
        text_run("1 "),
        field("PAGE", &text_run("2")),
        text_run(" 3"),
    ]
    .concat();
    let body = [
        format!(
            "<w:p>{}</w:p>",
            field(" PAGE \\* roman ", r#"<w:r><w:rPr><w:b/></w:rPr><w:t>iv</w:t></w:r>"#)
        ),
        // A field inside the result of another is part of its result.
        format!("<w:p>{}</w:p>", field("DATE \\@ \"d MMMM\"", &nested)),
        // A field without a separator has no result.
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/><w:instrText>NUMPAGES</w:instrText><w:fldChar w:fldCharType="end"/></w:r></w:p>"#.to_owned(),
        // A field that does not end in its paragraph keeps the result it has there.
        format!(
            "<w:p>{}{}</w:p>",
            r#"<w:r><w:fldChar w:fldCharType="begin"/><w:instrText>SECTIONPAGES</w:instrText><w:fldChar w:fldCharType="separate"/></w:r>"#,
            text_run("5")
        ),
        // A separator and an end without a beginning are stray.
        format!(
            "<w:p>{}{}</w:p>",
            r#"<w:r><w:fldChar w:fldCharType="separate"/><w:fldChar w:fldCharType="end"/></w:r>"#,
            text_run("x")
        ),
        r#"<w:p><w:fldSimple w:instr=" PAGE \* ALPHABETIC "><w:r><w:t>B</w:t></w:r></w:fldSimple></w:p>"#.to_owned(),
        // A complex field begun inside a simple field ends with it; what follows the
        // simple field is not part of it (from Copilot's review of #158).
        r#"<w:p><w:fldSimple w:instr="PAGE"><w:r><w:fldChar w:fldCharType="begin"/><w:instrText>NUMPAGES</w:instrText><w:fldChar w:fldCharType="separate"/><w:t>9</w:t></w:r></w:fldSimple><w:r><w:t>after</w:t></w:r></w:p>"#.to_owned(),
        // The legacy page number is a PAGE field.
        r#"<w:p><w:r><w:pgNum/></w:r></w:p>"#.to_owned(),
        // Content before the separator is the instruction, which shows nothing.
        format!(
            "<w:p>{}</w:p>",
            field("PAGE", &text_run("7")).replace(
                r#"<w:r><w:fldChar w:fldCharType="separate"/>"#,
                &format!("{}{}", text_run("hidden"), r#"<w:r><w:fldChar w:fldCharType="separate"/>"#)
            )
        ),
    ]
    .concat();
    let document = open(&body);
    let translation = translate(&document);
    assert_eq!(
        contents(&translation),
        [
            vec!["field Page Some(LowerRoman) [text iv]"],
            vec![r#"field Other("DATE") None [text 1 , text 2, text  3]"#],
            vec!["field NumPages None []"],
            vec!["field SectionPages None [text 5]"],
            vec!["text x"],
            vec!["field Page Some(UpperLetter) [text B]"],
            vec!["field Page None [text 9]", "text after"],
            vec!["field Page None []"],
            vec!["field Page None [text 7]"],
        ]
    );
    // A computed value takes the style of the result's first piece.
    let ir = translation.document();
    let ir::Inline::Field(page) = &paragraphs(&translation)[0].inlines()[0] else {
        panic!("a field");
    };
    assert!(ir.run_style(page.style()).unwrap().bold());
}

#[test]
fn takes_revisions_as_accepted_and_sees_through_containers() {
    let document = open(
        r#"<w:p><w:ins w:id="1" w:author="A"><w:r><w:t>in </w:t></w:r></w:ins><w:del w:id="2" w:author="A"><w:r><w:delText>gone</w:delText></w:r></w:del><w:moveFrom w:id="3" w:author="A"><w:r><w:t>away</w:t></w:r></w:moveFrom><w:moveTo w:id="4" w:author="A"><w:r><w:t>here </w:t></w:r></w:moveTo><w:hyperlink w:anchor="top"><w:r><w:t>link </w:t></w:r></w:hyperlink><w:sdt><w:sdtContent><w:r><w:t>control</w:t></w:r></w:sdtContent></w:sdt><w:bookmarkStart w:id="0" w:name="b"/><w:bookmarkEnd w:id="0"/><w:proofErr w:type="spellStart"/></w:p><w:bookmarkStart w:id="1" w:name="between"/><w:sdt><w:sdtContent><w:p><w:r><w:t>in a block control</w:t></w:r></w:p></w:sdtContent></w:sdt><w:bookmarkEnd w:id="1"/>"#,
    );
    let translation = translate(&document);
    // The hyperlink is a link around its text; a bookmark starts where it stands, or at
    // the next paragraph when it stands among blocks (#570).
    assert_eq!(
        contents(&translation),
        [
            vec![
                "text in ",
                "text here ",
                "LinkStart { target: Bookmark(\"top\") }",
                "text link ",
                "LinkEnd",
                "text control",
                "Bookmark { name: \"b\" }",
            ],
            vec!["Bookmark { name: \"between\" }", "text in a block control"],
        ]
    );
    // Bookmarks and proofing marks are not listed.
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn translates_absolute_position_tabs() {
    let tab = |base: &str, alignment: &str, leader: &str| {
        format!(
            r#"<w:r><w:ptab w:relativeTo="{base}" w:alignment="{alignment}" w:leader="{leader}"/></w:r>"#
        )
    };
    let body = format!(
        "<w:p>{}{}{}{}{}</w:p><w:p>{}</w:p>",
        tab("margin", "left", "none"),
        tab("indent", "center", "dot"),
        tab("margin", "right", "hyphen"),
        tab("indent", "right", "underscore"),
        tab("margin", "center", "middleDot"),
        // Not valid, so left out and listed.
        tab("page", "left", "none"),
    );
    let translation = translate(&open(&body));
    let inlines: Vec<String> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(describe)
        .collect();
    assert_eq!(
        inlines,
        [
            "position tab Start Margins None",
            "position tab Center Indents Dot",
            "position tab End Margins Hyphen",
            "position tab End Indents Underscore",
            "position tab Center Margins MiddleDot",
        ]
    );
    assert!(paragraphs(&translation)[1].inlines().is_empty());
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        ["sections[0].blocks[1].inlines: an element in a run is left out (w:ptab)"]
    );
    // A field whose result starts with one takes its style.
    let field_char = |kind: &str| format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#);
    let bold = tab("margin", "right", "none").replace("<w:r>", "<w:r><w:rPr><w:b/></w:rPr>");
    let translation = translate(&open(&format!(
        "<w:p>{}<w:r><w:instrText>PAGE</w:instrText></w:r>{}{bold}{}{}</w:p>",
        field_char("begin"),
        field_char("separate"),
        text_run("7"),
        field_char("end"),
    )));
    let ir::Inline::Field(page) = &paragraphs(&translation)[0].inlines()[0] else {
        panic!("a field");
    };
    assert!(
        translation
            .document()
            .run_style(page.style())
            .unwrap()
            .bold()
    );
}

#[test]
fn lists_what_it_leaves_out() {
    let document = open(
        r#"<w:p><w:r><w:drawing/></w:r><w:r><w:footnoteReference w:id="1"/><w:endnoteReference w:id="2"/><w:dayShort/></w:r><m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"/></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:altChunk r:id="rId9"/><w:p><w:pPr><w:ind w:leftChars="200"/></w:pPr></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId8"/></w:sectPr>"#,
    );
    let translation = translate(&document);
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        [
            "sections[0].blocks[0].inlines: a drawing that shows no picture (a shape, chart or group) is left out",
            "sections[0].blocks[0].inlines: a reference to footnote 1, which the document does not have, is left out",
            "sections[0].blocks[0].inlines: a reference to endnote 2, which the document does not have, is left out",
            "sections[0].blocks[0].inlines: an element in a run is left out (w:dayShort)",
            "sections[0].blocks[0].inlines: an equation is left out",
            "sections[0].blocks[2]: a block-level w:altChunk is left out",
        ]
    );
    assert!(
        translation
            .left_out()
            .iter()
            .all(|entry| entry.kind() == ReportKind::FeatureUnsupported)
    );
}

#[test]
fn lists_what_sections_paragraphs_and_runs_have_that_the_ir_leaves_out() {
    // Issue #303: the PDF shows these otherwise than Word would, so the report says so,
    // each once per document, at its first place: a document may use one on every line,
    // in every row, or in every section (a mail merge writes a section per letter).
    let runs: String = [
        "<w:emboss/>",
        "<w:imprint/>",
        "<w:outline/>",
        "<w:shadow/>",
        r#"<w:em w:val="dot"/>"#,
        r#"<w:bdr w:val="single" w:sz="4"/>"#,
    ]
    .map(|r_pr| format!("<w:r><w:rPr>{r_pr}</w:rPr><w:t>x</w:t></w:r>"))
    .concat();
    let paragraphs = [
        r#"<w:p><w:pPr><w:bidi/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:framePr w:w="2000" w:hAnchor="page"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:framePr w:dropCap="drop" w:lines="3"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="A" w:date="2026-01-01T00:00:00Z"/></w:rPr></w:pPr><w:r><w:t>first</w:t></w:r></w:p>"#,
        r#"<w:tbl><w:tr><w:trPr><w:del w:id="2" w:author="A" w:date="2026-01-01T00:00:00Z"/></w:trPr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#,
    ]
    .concat();
    let section = r#"<w:pgBorders><w:top w:val="single" w:sz="4"/></w:pgBorders><w:lnNumType w:countBy="1"/><w:textDirection w:val="tbRl"/><w:docGrid w:type="lines" w:linePitch="360"/>"#;
    let body = format!(
        "<w:p>{runs}{runs}</w:p>{paragraphs}<w:p><w:pPr><w:sectPr>{section}</w:sectPr></w:pPr></w:p>{paragraphs}<w:p/><w:sectPr>{section}</w:sectPr>"
    );
    let translation = translate(&open(&body));
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        [
            "sections[0]: page borders (w:pgBorders) are not drawn, here and in every other section that has them",
            "sections[0]: line numbers (w:lnNumType) are not drawn, here and in every other section that has them",
            "sections[0]: the document grid (w:docGrid) is not followed, here and in every other section that has one",
            "sections[0]: vertical text (w:textDirection) is laid out horizontally, here and in every other section that has it",
            "sections[0].blocks[0].inlines: embossed text (w:emboss) is drawn plain, here and wherever else the document has it",
            "sections[0].blocks[0].inlines: engraved text (w:imprint) is drawn plain, here and wherever else the document has it",
            "sections[0].blocks[0].inlines: outlined text (w:outline) is drawn plain, here and wherever else the document has it",
            "sections[0].blocks[0].inlines: shadowed text (w:shadow) is drawn without its shadow, here and wherever else the document has it",
            "sections[0].blocks[0].inlines: emphasis marks (w:em) are not drawn, here and wherever else the document has them",
            "sections[0].blocks[0].inlines: borders around text (w:bdr) are not drawn, here and wherever else the document has them",
            "sections[0].blocks[1]: a right-to-left paragraph (w:bidi) is laid out left to right, here and wherever else the document has one",
            "sections[0].blocks[2]: a text frame (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
            "sections[0].blocks[3]: a drop cap (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
            "sections[0].blocks[4]: a paragraph mark deleted or moved away as a tracked change (w:del or w:moveFrom) is kept, so the paragraph is not joined to the next as in Word's PDF of the document without markup, here and wherever else the document has one",
            "sections[0].blocks[5].rows[0]: a table row deleted or moved away as a tracked change (w:del, or w:moveFrom on the marks of its cells) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one",
        ]
    );
}

#[test]
fn takes_as_many_columns_of_their_own_widths_as_the_section_says() {
    // `E-columns-shape-more.docx` and `E-columns-shape-fewer.docx`.
    let widths = |number: &str| -> Vec<f64> {
        let columns = format!(
            r#"<w:sectPr><w:cols {number} w:equalWidth="0"><w:col w:w="1600" w:space="600"/><w:col w:w="2400" w:space="600"/><w:col w:w="3000"/></w:cols></w:sectPr>"#
        );
        let translation = translate(&open(&format!("<w:p/>{columns}")));
        let columns = translation.document().sections()[0].columns();
        columns.widths().iter().map(|c| c.width().0).collect()
    };
    assert_eq!(widths(r#"w:num="2""#), [80.0, 120.0]);
    assert_eq!(widths(r#"w:num="1""#), [80.0]);
    for all in ["", r#"w:num="0""#, r#"w:num="3""#, r#"w:num="4""#] {
        assert_eq!(widths(all), [80.0, 120.0, 150.0], "{all}");
    }
}

#[test]
fn lists_the_columns_of_a_right_to_left_section() {
    // The IR's columns run from the left; those of a section with w:bidi from the right.
    let entries = |sections: [&str; 2]| -> Vec<String> {
        let [first, last] = sections;
        let body = format!(
            "<w:p><w:pPr><w:sectPr>{first}</w:sectPr></w:pPr></w:p><w:p/><w:sectPr>{last}</w:sectPr>"
        );
        translate(&open(&body))
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    let two = r#"<w:cols w:num="2"/><w:bidi/>"#;
    let own = r#"<w:cols w:num="2" w:equalWidth="0"><w:col w:w="3000" w:space="400"/><w:col w:w="5000"/></w:cols><w:bidi/>"#;
    let entry = "the columns of a right-to-left section (w:bidi) are laid out from left to right, here and in every other section that has them";
    assert_eq!(entries([two, own]), [format!("sections[0]: {entry}")]);
    assert_eq!(entries(["", own]), [format!("sections[1]: {entry}")]);
    // One column, also of its own width beside a number of two, and columns from the left.
    let one = r#"<w:cols w:num="2" w:equalWidth="0"><w:col w:w="3000"/></w:cols><w:bidi/>"#;
    assert_eq!(entries(["<w:bidi/>", one]), [""; 0]);
    let off = r#"<w:cols w:num="2"/><w:bidi w:val="0"/>"#;
    assert_eq!(entries([r#"<w:cols w:num="2"/>"#, off]), [""; 0]);
}

#[test]
fn lists_page_borders_of_any_side_or_of_pictures_and_drop_caps_in_the_margin() {
    // Issue #303 and the review of #326: a page border on any one side, or one of
    // pictures (w:art, whose w:val then names the art); a drop cap in the margin.
    let entries = |body: &str| -> Vec<String> {
        translate(&open(body))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let borders =
        "page borders (w:pgBorders) are not drawn, here and in every other section that has them";
    for side in [
        r#"<w:left w:val="single" w:sz="4"/>"#,
        r#"<w:bottom w:val="double" w:sz="4"/>"#,
        r#"<w:right w:val="dotted" w:sz="4"/>"#,
        r#"<w:top w:val="apples" w:sz="20"/>"#,
    ] {
        let body = format!("<w:p/><w:sectPr><w:pgBorders>{side}</w:pgBorders></w:sectPr>");
        assert_eq!(entries(&body), [borders], "{side}");
    }
    assert_eq!(
        entries(r#"<w:p><w:pPr><w:framePr w:dropCap="margin" w:lines="2"/></w:pPr></w:p>"#),
        [
            "a drop cap (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one"
        ]
    );
}

#[test]
fn lists_no_feature_of_a_run_that_shows_no_text() {
    // From the review of #326: a hidden run, or one that holds only a field's
    // instruction, shows nothing its features could change.
    let body = r#"<w:p><w:r><w:rPr><w:emboss/><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:rPr><w:shadow/></w:rPr><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#;
    let translation = translate(&open(body));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn lists_a_border_around_a_run_of_a_tab_and_the_glyph_features_of_symbols_and_references() {
    // From the re-check of #326: a border is drawn around a tab too (a picture in the
    // line: `tests::drawing`), but the features of glyphs only around what shows text:
    // a symbol, a non-breaking hyphen, a note's reference mark, a legacy page number.
    let messages = |document: &Document| -> Vec<String> {
        translate(document)
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let run = |r_pr: &str, content: &str| {
        open(&format!(
            "<w:p><w:r><w:rPr>{r_pr}</w:rPr>{content}</w:r></w:p>"
        ))
    };
    let border = r#"<w:bdr w:val="single" w:sz="4"/>"#;
    let bordered =
        "borders around text (w:bdr) are not drawn, here and wherever else the document has them";
    let embossed =
        "embossed text (w:emboss) is drawn plain, here and wherever else the document has it";
    assert_eq!(messages(&run(border, "<w:tab/>")), [bordered]);
    let position_tab = r#"<w:ptab w:relativeTo="margin" w:alignment="center" w:leader="none"/>"#;
    assert_eq!(messages(&run(border, position_tab)), [bordered]);
    assert_eq!(
        messages(&run(&format!("{border}<w:emboss/>"), "<w:tab/>")),
        [bordered]
    );
    assert!(messages(&run(&format!("{border}<w:vanish/>"), "<w:tab/>")).is_empty());
    for content in [
        r#"<w:sym w:font="Symbol" w:char="F041"/>"#,
        "<w:noBreakHyphen/>",
        "<w:pgNum/>",
    ] {
        assert_eq!(
            messages(&run("<w:emboss/>", content)),
            [embossed],
            "{content}"
        );
    }
    // A note's reference in the text and the note's own reference mark; the note is
    // translated where it is referred to.
    let footnotes = |r_pr: &str| {
        let footnotes = format!(
            r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1"><w:p><w:r><w:rPr>{r_pr}</w:rPr><w:footnoteRef/></w:r></w:p></w:footnote></w:footnotes>"#
        );
        [("footnotes", "footnotes.xml", footnotes)]
    };
    let entries = |reference: &str, mark: &str| -> Vec<String> {
        let body = format!(
            r#"<w:p><w:r><w:rPr>{reference}</w:rPr><w:footnoteReference w:id="1"/></w:r></w:p>"#
        );
        translate(&with_parts(&body, &footnotes(mark)))
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(
        entries("<w:emboss/>", ""),
        [format!("sections[0].blocks[0].inlines: {embossed}")]
    );
    assert_eq!(
        entries("", "<w:emboss/>"),
        [format!("notes[0].blocks[0].inlines: {embossed}")]
    );
    let endnotes =
        format!(r#"<w:endnotes xmlns:w="{W}"><w:endnote w:id="1"><w:p/></w:endnote></w:endnotes>"#);
    let body = r#"<w:p><w:r><w:rPr><w:emboss/></w:rPr><w:endnoteReference w:id="1"/></w:r></w:p>"#;
    let left_out: Vec<String> =
        translate(&with_parts(body, &[("endnotes", "endnotes.xml", endnotes)]))
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect();
    assert_eq!(
        left_out,
        [format!("sections[0].blocks[0].inlines: {embossed}")]
    );
}

#[test]
fn lists_word_s_text_effects_once_but_no_value_that_changes_nothing() {
    // Issue #339: Word 2010's effects of text ([MS-DOCX] 2.6.1) have no place in the
    // IR's run style, so the PDF draws the text plain. Word writes some with values that
    // change nothing, as in the list levels of LibreOffice's
    // tdf166205_first_page_header_footer_visible.docx: those are no entry. Attributes not
    // written take [MS-DOCX]'s defaults (2.6.3), mostly 0.
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    let messages = |r_pr: &str, content: &str| -> Vec<String> {
        let body =
            format!(r#"<w:p><w:r><w:rPr xmlns:w14="{W14}">{r_pr}</w:rPr>{content}</w:r></w:p>"#);
        translate(&open(&body))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let glow = "glowing text (w14:glow) is drawn without its glow, here and wherever else the document has it";
    let shadow = "text with a shadow effect (w14:shadow) is drawn without its shadow, here and wherever else the document has it";
    let reflection = "a reflection of text (w14:reflection) is not drawn, here and wherever else the document has one";
    let outline = "an outline of text (w14:textOutline) is not drawn, here and wherever else the document has one";
    let fill = "a fill of text (w14:textFill) is not applied, so the text is drawn in its colour, here and wherever else the document has one";
    let depth = "3-D text (w14:scene3d, w14:props3d) is drawn flat, here and wherever else the document has it";
    let red = r#"<w14:srgbClr w14:val="FF0000"/>"#;
    let full = r#"w14:sx="100000" w14:sy="100000""#;
    let front = r#"<w14:camera w14:prst="orthographicFront"/>"#;
    let listed = [
        (format!(r#"<w14:glow w14:rad="63500">{red}</w14:glow>"#), glow),
        (
            format!(
                r#"<w14:shadow w14:blurRad="50800" w14:dist="38100" w14:dir="2700000" w14:sx="100000" w14:sy="100000" w14:kx="0" w14:ky="0" w14:algn="tl">{red}</w14:shadow>"#
            ),
            shadow,
        ),
        // A blurred shadow right under the text shows as a halo; each other difference
        // from one right under it shows too.
        (format!(r#"<w14:shadow w14:blurRad="25400" {full}>{red}</w14:shadow>"#), shadow),
        (format!(r#"<w14:shadow w14:dist="38100" {full}>{red}</w14:shadow>"#), shadow),
        (format!(r#"<w14:shadow w14:sx="90000" w14:sy="100000">{red}</w14:shadow>"#), shadow),
        (format!(r#"<w14:shadow w14:sx="100000" w14:sy="90000">{red}</w14:shadow>"#), shadow),
        (format!(r#"<w14:shadow w14:kx="-800400" {full}>{red}</w14:shadow>"#), shadow),
        (format!(r#"<w14:shadow w14:ky="800400" {full}>{red}</w14:shadow>"#), shadow),
        (
            r#"<w14:reflection w14:blurRad="6350" w14:stA="50000" w14:stPos="0" w14:endA="300" w14:endPos="50000" w14:dist="29997" w14:dir="5400000" w14:fadeDir="5400000" w14:sx="100000" w14:sy="-100000" w14:kx="0" w14:ky="0" w14:algn="bl"/>"#.to_owned(),
            reflection,
        ),
        // Only an end opacity, or only a start one, the other at its default of 0.
        (format!(r#"<w14:reflection w14:endA="300" w14:endPos="50000" {full}/>"#), reflection),
        (format!(r#"<w14:reflection w14:stA="47000" w14:endPos="50000" {full}/>"#), reflection),
        (
            format!(r#"<w14:textOutline w14:w="9525"><w14:solidFill>{red}</w14:solidFill></w14:textOutline>"#),
            outline,
        ),
        (
            format!(r#"<w14:textOutline w14:w="0"><w14:gradFill><w14:gsLst><w14:gs w14:pos="0">{red}</w14:gs></w14:gsLst></w14:gradFill></w14:textOutline>"#),
            outline,
        ),
        ("<w14:textFill><w14:noFill/></w14:textFill>".to_owned(), fill),
        (
            format!(r#"<w14:textFill><w14:gradFill><w14:gsLst><w14:gs w14:pos="0">{red}</w14:gs></w14:gsLst></w14:gradFill></w14:textFill>"#),
            fill,
        ),
        // Another colour than the text's (automatic), one changed by transparency, black
        // over red text (a fill without a child, a solid fill without a colour), and a
        // theme colour without a theme part to resolve it.
        (format!("<w14:textFill><w14:solidFill>{red}</w14:solidFill></w14:textFill>"), fill),
        (
            r#"<w:color w:val="FF0000"/><w14:textFill><w14:solidFill><w14:srgbClr w14:val="FF0000"><w14:alpha w14:val="74000"/></w14:srgbClr></w14:solidFill></w14:textFill>"#.to_owned(),
            fill,
        ),
        (r#"<w:color w:val="FF0000"/><w14:textFill/>"#.to_owned(), fill),
        (
            r#"<w:color w:val="FF0000"/><w14:textFill><w14:solidFill/></w14:textFill>"#.to_owned(),
            fill,
        ),
        (
            r#"<w14:textFill><w14:solidFill><w14:schemeClr w14:val="tx1"/></w14:solidFill></w14:textFill>"#.to_owned(),
            fill,
        ),
        (
            r#"<w14:scene3d><w14:camera w14:prst="isometricRightUp"/><w14:lightRig w14:rig="threePt" w14:dir="t"/></w14:scene3d>"#.to_owned(),
            depth,
        ),
        (
            r#"<w14:props3d w14:extrusionH="0" w14:contourW="0" w14:prstMaterial="warmMatte"><w14:bevelT w14:w="27940" w14:h="12700" w14:prst="circle"/></w14:props3d>"#.to_owned(),
            depth,
        ),
        (r#"<w14:props3d w14:contourW="8890"/>"#.to_owned(), depth),
    ];
    for (r_pr, message) in &listed {
        assert_eq!(messages(r_pr, "<w:t>x</w:t>"), [*message], "{r_pr}");
    }
    // Values that change nothing, all in one run; the text's own colour as a fill.
    let nothing = format!(
        r#"<w:color w:val="FF0000"/><w14:glow w14:rad="0">{red}</w14:glow><w14:shadow w14:blurRad="0" w14:dist="0" w14:dir="0" w14:sx="0" w14:sy="0" w14:kx="0" w14:ky="0" w14:algn="none">{red}</w14:shadow><w14:reflection w14:blurRad="0" w14:stA="0" w14:stPos="0" w14:endA="0" w14:endPos="0" w14:dist="0" w14:dir="0" w14:fadeDir="0" w14:sx="0" w14:sy="0" w14:kx="0" w14:ky="0" w14:algn="none"/><w14:textOutline w14:w="0" w14:cap="rnd" w14:cmpd="sng" w14:algn="ctr"><w14:noFill/><w14:prstDash w14:val="solid"/><w14:bevel/></w14:textOutline><w14:textFill><w14:solidFill>{red}</w14:solidFill></w14:textFill><w14:scene3d>{front}<w14:lightRig w14:rig="threePt" w14:dir="t"><w14:rot w14:lat="0" w14:lon="0" w14:rev="0"/></w14:lightRig></w14:scene3d><w14:props3d w14:extrusionH="0" w14:contourW="0" w14:prstMaterial="none"/>"#
    );
    assert!(messages(&nothing, "<w:t>x</w:t>").is_empty());
    for r_pr in [
        "<w14:glow/>".to_owned(),
        // Scaled to nothing: sx and sy are 0 unless written.
        format!("<w14:shadow>{red}</w14:shadow>"),
        format!(r#"<w14:shadow w14:blurRad="25400">{red}</w14:shadow>"#),
        format!(r#"<w14:shadow w14:blurRad="25400" w14:sx="0" w14:sy="100000">{red}</w14:shadow>"#),
        format!(r#"<w14:shadow w14:blurRad="25400" w14:sx="100000" w14:sy="0">{red}</w14:shadow>"#),
        format!(r#"<w14:shadow {full}>{red}</w14:shadow>"#),
        "<w14:reflection/>".to_owned(),
        format!("<w14:reflection {full}/>"),
        // Opaque, but of size 0: endPos at its default.
        format!(r#"<w14:reflection w14:stA="50000" w14:endA="300" {full}/>"#),
        r#"<w14:reflection w14:stA="50000" w14:sx="0" w14:sy="-100000"/>"#.to_owned(),
        r#"<w14:reflection w14:stA="50000" w14:sx="100000" w14:sy="0"/>"#.to_owned(),
        r#"<w14:textOutline w14:w="9525"/>"#.to_owned(),
        // Black over black text.
        r#"<w:color w:val="000000"/><w14:textFill/>"#.to_owned(),
        r#"<w:color w:val="000000"/><w14:textFill><w14:solidFill/></w14:textFill>"#.to_owned(),
        format!("<w14:scene3d>{front}</w14:scene3d>"),
        // A bevel without a width or a height (0 unless written), and depth and a bottom
        // bevel facing away from a camera in front.
        "<w14:props3d><w14:bevelT/></w14:props3d>".to_owned(),
        r#"<w14:props3d><w14:bevelT w14:w="38100"/></w14:props3d>"#.to_owned(),
        r#"<w14:props3d><w14:bevelT w14:h="38100"/></w14:props3d>"#.to_owned(),
        r#"<w14:props3d w14:extrusionH="57150"><w14:bevelB w14:w="38100" w14:h="38100"/></w14:props3d>"#.to_owned(),
    ] {
        assert!(messages(&r_pr, "<w:t>x</w:t>").is_empty(), "{r_pr}");
    }
    // A hidden run, or one with no text, shows nothing they could change.
    let glowing = format!(r#"<w14:glow w14:rad="63500">{red}</w14:glow>"#);
    assert!(messages(&format!("<w:vanish/>{glowing}"), "<w:t>x</w:t>").is_empty());
    assert!(messages(&glowing, "<w:tab/>").is_empty());
    // What a style gives counts, effect by effect, and a run's own value that changes
    // nothing wins over it.
    let off = [
        r#"<w14:glow w14:rad="0"/>"#,
        "<w14:shadow/>",
        "<w14:reflection/>",
        "<w14:textOutline><w14:noFill/></w14:textOutline>",
        r#"<w14:textFill><w14:solidFill><w14:srgbClr w14:val="000000"/></w14:solidFill></w14:textFill>"#,
        format!("<w14:scene3d>{front}</w14:scene3d>").leak(),
        "<w14:props3d/>",
    ];
    let given = [0, 1, 8, 11, 13, 20, 21];
    for (&at, own) in given.iter().zip(off) {
        let (r_pr, message) = &listed[at];
        let styles = (
            "styles",
            "styles.xml",
            format!(
                r#"<w:styles xmlns:w="{W}" xmlns:w14="{W14}"><w:style w:type="character" w:styleId="Effect"><w:name w:val="Effect"/><w:rPr>{r_pr}</w:rPr></w:style></w:styles>"#
            ),
        );
        let entries = |own: &str| -> Vec<String> {
            let body = format!(
                r#"<w:p><w:r><w:rPr xmlns:w14="{W14}"><w:rStyle w:val="Effect"/><w:color w:val="000000"/>{own}</w:rPr><w:t>x</w:t></w:r></w:p>"#
            );
            translate(&with_parts(&body, std::slice::from_ref(&styles)))
                .left_out()
                .iter()
                .map(|entry| entry.message().to_owned())
                .collect()
        };
        assert_eq!(entries(""), [*message], "{r_pr}");
        assert!(entries(own).is_empty(), "{own} over {r_pr}");
    }
    // A fill of a theme colour is the theme's colour: the text's own changes nothing.
    let theme = (
        "theme",
        "theme/theme1.xml",
        format!(
            r#"<a:theme xmlns:a="{A}" name="T"><a:themeElements><a:clrScheme name="C"><a:dk1><a:srgbClr val="000000"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="111111"/></a:dk2><a:lt2><a:srgbClr val="EEEEEE"/></a:lt2><a:accent1><a:srgbClr val="4F81BD"/></a:accent1><a:accent2><a:srgbClr val="C0504D"/></a:accent2><a:accent3><a:srgbClr val="030303"/></a:accent3><a:accent4><a:srgbClr val="040404"/></a:accent4><a:accent5><a:srgbClr val="050505"/></a:accent5><a:accent6><a:srgbClr val="060606"/></a:accent6><a:hlink><a:srgbClr val="0000FF"/></a:hlink><a:folHlink><a:srgbClr val="800080"/></a:folHlink></a:clrScheme><a:fontScheme name="F"><a:majorFont><a:latin typeface="Major"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Minor"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="S"/></a:themeElements></a:theme>"#
        ),
    );
    let themed = |scheme: &str| -> Vec<String> {
        let body = format!(
            r#"<w:p><w:r><w:rPr xmlns:w14="{W14}"><w:color w:val="4F81BD" w:themeColor="accent1"/><w14:textFill><w14:solidFill><w14:schemeClr w14:val="{scheme}"/></w14:solidFill></w14:textFill></w:rPr><w:t>x</w:t></w:r></w:p>"#
        );
        translate(&with_parts(&body, std::slice::from_ref(&theme)))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    assert!(themed("accent1").is_empty());
    assert_eq!(themed("accent2"), [fill]);
    // Each colour of the scheme is its theme colour, text and background through the
    // document's mapping, which here swaps them: a fill of each over text of its own theme
    // colour changes nothing, and one over another does.
    let mapping = (
        "settings",
        "settings.xml",
        format!(
            r#"<w:settings xmlns:w="{W}"><w:clrSchemeMapping w:bg1="dark1" w:t1="light1" w:bg2="dark2" w:t2="light2" w:accent1="accent1" w:accent2="accent2" w:accent3="accent3" w:accent4="accent4" w:accent5="accent5" w:accent6="accent6" w:hyperlink="hyperlink" w:followedHyperlink="followedHyperlink"/></w:settings>"#
        ),
    );
    let mapped = |text: &str, scheme: &str| -> Vec<String> {
        let body = format!(
            r#"<w:p><w:r><w:rPr xmlns:w14="{W14}"><w:color w:val="000000" w:themeColor="{text}"/><w14:textFill><w14:solidFill><w14:schemeClr w14:val="{scheme}"/></w14:solidFill></w14:textFill></w:rPr><w:t>x</w:t></w:r></w:p>"#
        );
        translate(&with_parts(&body, &[theme.clone(), mapping.clone()]))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let pairs = [
        ("background1", "bg1"),
        ("text1", "tx1"),
        ("background2", "bg2"),
        ("text2", "tx2"),
        ("dark1", "dk1"),
        ("light1", "lt1"),
        ("dark2", "dk2"),
        ("light2", "lt2"),
        ("accent3", "accent3"),
        ("accent4", "accent4"),
        ("accent5", "accent5"),
        ("accent6", "accent6"),
        ("hyperlink", "hlink"),
        ("followedHyperlink", "folHlink"),
    ];
    for (text, scheme) in pairs {
        assert!(mapped(text, scheme).is_empty(), "{scheme} over {text}");
    }
    // tx1 is light 1 through the mapping, dk1 dark 1 whatever the mapping says.
    assert_eq!(mapped("text1", "dk1"), [fill]);
    assert_eq!(mapped("dark1", "tx1"), [fill]);
    // A gradient is listed over text of any colour, black too.
    let gradient = r#"<w:color w:val="000000"/><w14:textFill><w14:gradFill><w14:gsLst><w14:gs w14:pos="0"><w14:srgbClr w14:val="000000"/></w14:gs></w14:gsLst></w14:gradFill></w14:textFill>"#;
    assert_eq!(messages(gradient, "<w:t>x</w:t>"), [fill]);
}

#[test]
fn lists_what_a_list_label_asks_for_as_a_run_s() {
    // From the review of #362: a label is drawn with its run style as runs are, so what
    // its format asks for and the PDF leaves out is listed; before, only runs were looked
    // at. The label's level asks for old-style figures and emboss, the text for nothing.
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    let decimal = r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/>"#;
    let labelled = |r_pr: &str, hidden: bool, level: &str| -> Vec<String> {
        let mark = if hidden {
            "<w:rPr><w:vanish/></w:rPr>"
        } else {
            ""
        };
        let body = format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>{mark}</w:pPr><w:r><w:t>text</w:t></w:r></w:p>"#
        );
        let numbering = format!(
            r#"<w:numbering xmlns:w="{W}" xmlns:w14="{W14}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0">{level}<w:rPr>{r_pr}</w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        );
        let settings = format!(
            r#"<w:settings xmlns:w="{W}"><w:compat><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/></w:compat></w:settings>"#
        );
        translate(&with_parts(
            &body,
            &[
                ("numbering", "numbering.xml", numbering),
                ("settings", "settings.xml", settings),
            ],
        ))
        .left_out()
        .iter()
        .map(|entry| entry.message().to_owned())
        .collect()
    };
    let messages = |r_pr: &str, hidden: bool| labelled(r_pr, hidden, decimal);
    let found = messages(r#"<w14:numForm w14:val="oldStyle"/><w:emboss/>"#, false);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().any(|m| m.contains("w14:numForm")), "{found:?}");
    assert!(found.iter().any(|m| m.contains("w:emboss")), "{found:?}");
    // A label hidden with its paragraph mark shows nothing.
    assert!(messages(r#"<w14:numForm w14:val="oldStyle"/>"#, true).is_empty());
    // A label that asks for nothing lists nothing.
    assert!(messages("", false).is_empty());
    // From the re-check of #362: a label that draws nothing lists nothing, as Word and
    // the PDF draw no label: an empty text, the number of a level of format none alone,
    // an empty bullet. A character outside the placeholders draws something.
    let emboss = "<w:emboss/>";
    for level in [
        r#"<w:numFmt w:val="decimal"/><w:lvlText w:val=""/>"#,
        r#"<w:numFmt w:val="none"/><w:lvlText w:val="%1"/>"#,
        r#"<w:numFmt w:val="bullet"/><w:lvlText w:val=""/>"#,
    ] {
        assert!(labelled(emboss, false, level).is_empty(), "{level}");
    }
    for level in [
        r#"<w:numFmt w:val="none"/><w:lvlText w:val="%1."/>"#,
        r#"<w:numFmt w:val="bullet"/><w:lvlText w:val="-"/>"#,
    ] {
        assert_eq!(labelled(emboss, false, level).len(), 1, "{level}");
    }
    // From the next re-check: a placeholder of a deeper level makes Word ignore the whole
    // text (MS-OI29500 2.1.283 c), a line separator alone draws nothing, and the layout
    // reads only the first 256 characters of a text, counting a placeholder as two.
    let none_then_x = format!(
        r#"<w:numFmt w:val="none"/><w:lvlText w:val="{}x"/>"#,
        "%1".repeat(128)
    );
    for level in [
        r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="%2."/>"#,
        r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="Article %1.%2"/>"#,
        r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="&#x2028;"/>"#,
        &none_then_x,
    ] {
        assert!(labelled(emboss, false, level).is_empty(), "{level}");
    }
    let none_then_x = format!(
        r#"<w:numFmt w:val="none"/><w:lvlText w:val="{}x"/>"#,
        "%1".repeat(127)
    );
    assert_eq!(labelled(emboss, false, &none_then_x).len(), 1);
    // A tab is drawn as a space.
    let tab = r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="&#9;"/>"#;
    assert_eq!(labelled(emboss, false, tab).len(), 1);
    // Characters count one each against the bound.
    let separators_then_x = |separators: usize| {
        format!(
            r#"<w:numFmt w:val="decimal"/><w:lvlText w:val="{}x"/>"#,
            "&#x2028;".repeat(separators)
        )
    };
    assert!(labelled(emboss, false, &separators_then_x(256)).is_empty());
    assert_eq!(labelled(emboss, false, &separators_then_x(255)).len(), 1);
}

#[test]
fn lists_a_label_by_its_instance_s_levels_overrides_included() {
    // From the last re-check of #362. The mark asks for emboss, so every label does; an
    // entry means the label draws something. `levels` are the definition's w:lvl, `num`
    // what the w:num holds besides its definition, `items` the levels of the items.
    let listed = |levels: &str, num: &str, items: &[u8]| -> bool {
        let body: String = items
            .iter()
            .map(|level| {
                format!(
                    r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr><w:rPr><w:emboss/></w:rPr></w:pPr><w:r><w:t>text</w:t></w:r></w:p>"#
                )
            })
            .collect();
        let numbering = format!(
            r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0">{levels}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/>{num}</w:num></w:numbering>"#
        );
        !translate(&with_parts(
            &body,
            &[("numbering", "numbering.xml", numbering)],
        ))
        .left_out()
        .is_empty()
    };
    let level = |at: u8, format: &str, text: &str| {
        format!(
            r#"<w:lvl w:ilvl="{at}"><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/></w:lvl>"#
        )
    };
    let replace = |at: u8, format: &str, text: &str| {
        format!(
            r#"<w:lvlOverride w:ilvl="{at}">{}</w:lvlOverride>"#,
            level(at, format, text)
        )
    };
    // An override's level replaces the definition's, both ways.
    assert!(listed(&level(0, "decimal", "%1."), "", &[0]));
    assert!(!listed(
        &level(0, "decimal", "%1."),
        &replace(0, "decimal", ""),
        &[0]
    ));
    assert!(listed(
        &level(0, "decimal", ""),
        &replace(0, "decimal", "%1."),
        &[0]
    ));
    // Each level of an instance has its own answer: items of a level that draws nothing,
    // then of one that draws its number.
    let two = format!("{}{}", level(0, "decimal", ""), level(1, "decimal", "%2."));
    assert!(listed(&two, "", &[0, 1]));
    assert!(!listed(&two, "", &[0, 0]));
    // A level the definition does not have draws nothing; a placeholder of a missing
    // level writes its number in decimal.
    assert!(!listed(&level(0, "decimal", "%1."), "", &[2]));
    let gap = format!(
        "{}{}",
        level(0, "decimal", "%1."),
        level(2, "decimal", "%2")
    );
    assert!(listed(&gap, "", &[2]));
    // Past the definition's last level, through an override's replacement, too.
    assert!(listed(
        &level(0, "decimal", "%1."),
        &replace(2, "decimal", "%2"),
        &[2]
    ));
    // U+007F is drawn as a bullet; the line and paragraph separators draw nothing; an odd
    // count leaves no room for a placeholder at the end of the 256.
    assert!(listed(&level(0, "decimal", "&#127;"), "", &[0]));
    assert!(!listed(&level(0, "decimal", "&#8232;&#8233;"), "", &[0]));
    assert!(!listed(
        &level(0, "decimal", &format!("{}%1", "&#8232;".repeat(255))),
        "",
        &[0]
    ));
    assert!(listed(
        &level(0, "decimal", &format!("{}%1", "&#8232;".repeat(254))),
        "",
        &[0]
    ));
}

#[test]
fn lists_a_label_by_the_number_formats_of_the_levels_it_names_once_per_level() {
    // A number of a bullet level writes nothing, unless the level naming it is legal; the
    // answer is worked out once for every item of a level of an instance.
    let labelled = |legal: &str, items: usize| -> Vec<String> {
        let item = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>text</w:t></w:r></w:p>"#;
        let numbering = format!(
            r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="-"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="decimal"/>{legal}<w:lvlText w:val="%1"/><w:rPr><w:emboss/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        );
        translate(&with_parts(
            &item.repeat(items),
            &[("numbering", "numbering.xml", numbering)],
        ))
        .left_out()
        .iter()
        .map(|entry| entry.message().to_owned())
        .collect()
    };
    assert!(labelled("", 1).is_empty());
    assert_eq!(labelled("<w:isLgl/>", 1).len(), 1);
    super::super::layout::WORK.set(super::super::layout::Work::default());
    assert!(labelled("", 200).is_empty());
    assert_eq!(super::super::layout::WORK.get().label_checks, 1);
}

#[test]
fn lists_word_s_figure_forms_and_stylistic_sets_with_open_type_features_on() {
    // Issue #361: Word 2010's choices of a font's figures and stylistic sets ([MS-DOCX]
    // 2.6.1) have no place in the IR's run style. Word applies the font's features only
    // with enableOpenTypeFeatures on, as it does ligatures; a choice of the font's
    // default changes nothing.
    const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    let messages = |r_pr: &str, open_type: bool| -> Vec<String> {
        let body = format!(
            r#"<w:p><w:r><w:rPr xmlns:w14="{W14}">{r_pr}</w:rPr><w:t>1234</w:t></w:r></w:p>"#
        );
        let setting = if open_type {
            r#"<w:compat><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/></w:compat>"#
        } else {
            ""
        };
        let settings = (
            "settings",
            "settings.xml",
            format!(r#"<w:settings xmlns:w="{W}">{setting}</w:settings>"#),
        );
        translate(&with_parts(&body, &[settings]))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let form = "lining or old-style figures (w14:numForm) are drawn in the font's default form, here and wherever else the document asks for them";
    let spacing = "proportional or tabular figures (w14:numSpacing) are drawn in the font's default spacing, here and wherever else the document asks for them";
    let sets = "stylistic sets (w14:stylisticSets) are not applied, here and wherever else the document has them";
    for (r_pr, message) in [
        (r#"<w14:numForm w14:val="oldStyle"/>"#, form),
        (r#"<w14:numForm w14:val="lining"/>"#, form),
        (r#"<w14:numSpacing w14:val="tabular"/>"#, spacing),
        (r#"<w14:numSpacing w14:val="proportional"/>"#, spacing),
        (
            r#"<w14:stylisticSets><w14:styleSet w14:id="1"/></w14:stylisticSets>"#,
            sets,
        ),
        (
            r#"<w14:stylisticSets><w14:styleSet w14:id="1" w14:val="false"/><w14:styleSet w14:id="2" w14:val="true"/></w14:stylisticSets>"#,
            sets,
        ),
    ] {
        assert_eq!(messages(r_pr, true), [message], "{r_pr}");
        assert!(
            messages(r_pr, false).is_empty(),
            "{r_pr} without the setting"
        );
    }
    for r_pr in [
        r#"<w14:numForm w14:val="default"/>"#,
        r#"<w14:numSpacing w14:val="default"/>"#,
        "<w14:stylisticSets/>",
        r#"<w14:stylisticSets><w14:styleSet w14:id="3" w14:val="0"/></w14:stylisticSets>"#,
        r#"<w14:stylisticSets><w14:styleSet w14:id="3" w14:val="false"/></w14:stylisticSets>"#,
        // Values not valid set nothing, as for ligatures: a form or spacing [MS-DOCX] does
        // not name, a set's value not of w14's ST_OnOff, a set outside 1 to 20 or none.
        r#"<w14:numForm w14:val="Lining"/>"#,
        r#"<w14:numSpacing w14:val=""/>"#,
        r#"<w14:stylisticSets><w14:styleSet w14:id="3" w14:val="off"/></w14:stylisticSets>"#,
        r#"<w14:stylisticSets><w14:styleSet w14:id="3" w14:val=" true"/></w14:stylisticSets>"#,
        r#"<w14:stylisticSets><w14:styleSet w14:id="21"/><w14:styleSet w14:id="0"/><w14:styleSet/></w14:stylisticSets>"#,
        // Only a w14:styleSet names a set.
        r#"<w14:stylisticSets><w14:other w14:id="5"/></w14:stylisticSets>"#,
    ] {
        assert!(messages(r_pr, true).is_empty(), "{r_pr}");
    }
    // Through a style, and turned off by a run's own default.
    let styles = (
        "styles",
        "styles.xml",
        format!(
            r#"<w:styles xmlns:w="{W}" xmlns:w14="{W14}"><w:style w:type="character" w:styleId="Old"><w:name w:val="Old"/><w:rPr><w14:numForm w14:val="oldStyle"/><w14:numSpacing w14:val="tabular"/><w14:stylisticSets><w14:styleSet w14:id="4"/></w14:stylisticSets></w:rPr></w:style></w:styles>"#
        ),
    );
    let settings = (
        "settings",
        "settings.xml",
        format!(
            r#"<w:settings xmlns:w="{W}"><w:compat><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/></w:compat></w:settings>"#
        ),
    );
    let entries = |own: &str| -> Vec<String> {
        let body = format!(
            r#"<w:p><w:r><w:rPr xmlns:w14="{W14}"><w:rStyle w:val="Old"/>{own}</w:rPr><w:t>1234</w:t></w:r></w:p>"#
        );
        translate(&with_parts(&body, &[styles.clone(), settings.clone()]))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    assert_eq!(entries(""), [form, spacing, sets]);
    assert!(entries(r#"<w14:numForm w14:val="default"/><w14:numSpacing w14:val="default"/><w14:stylisticSets/>"#).is_empty());
    // From the re-check of #362: a value not valid sets nothing, so the style's choice
    // stays, where the default would turn it off.
    assert_eq!(
        entries(r#"<w14:numForm w14:val="Lining"/><w14:numSpacing w14:val="Tabular"/>"#),
        [form, spacing, sets]
    );
    // The edges of a style set: 20 is the last set, and 1 is on.
    assert_eq!(
        messages(
            r#"<w14:stylisticSets><w14:styleSet w14:id="20"/></w14:stylisticSets>"#,
            true
        ),
        [sets]
    );
    assert_eq!(
        messages(
            r#"<w14:stylisticSets><w14:styleSet w14:id="2" w14:val="1"/></w14:stylisticSets>"#,
            true
        ),
        [sets]
    );
}

#[test]
fn lists_a_deleted_mark_only_where_a_block_follows_it() {
    // From the re-checks of #326: Word joins a paragraph whose mark is deleted to what
    // follows it, but the last paragraph of a cell or a story has nothing after it. Word
    // marks those of every cell of a row it deletes or moves away, and such a row is
    // listed as a row.
    let mark = |kind: &str, section: &str| {
        format!(
            r#"<w:p><w:pPr><w:rPr><w:{kind} w:id="1" w:author="A" w:date="2026-01-01T00:00:00Z"/></w:rPr>{section}</w:pPr><w:r><w:t>text</w:t></w:r></w:p>"#
        )
    };
    let deleted = mark("del", "");
    let entries = |document: &Document| -> Vec<String> {
        translate(document)
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    let message = "a paragraph mark deleted or moved away as a tracked change (w:del or w:moveFrom) is kept, so the paragraph is not joined to the next as in Word's PDF of the document without markup, here and wherever else the document has one";
    let row = |cell: &str| format!("<w:tbl><w:tr><w:tc>{cell}</w:tc></w:tr></w:tbl>");
    // A row of two cells, of which only the first's last mark is deleted, and one of
    // which only the last's is (LibreOffice's tdf157011_ins_del_empty_cols.docx).
    let one_of_two =
        |cell: &str| format!("<w:tbl><w:tr><w:tc>{cell}</w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>");
    let last_of_two =
        |cell: &str| format!("<w:tbl><w:tr><w:tc><w:p/></w:tc><w:tc>{cell}</w:tc></w:tr></w:tbl>");
    for body in [
        format!("{}<w:p/>", one_of_two(&deleted)),
        format!("{}<w:p/>", last_of_two(&deleted)),
        format!(
            r#"{}<w:p/>"#,
            one_of_two(&format!(r#"<w:p/>{deleted}<w:bookmarkEnd w:id="0"/>"#))
        ),
        format!("<w:p/>{deleted}"),
    ] {
        assert!(entries(&open(&body)).is_empty(), "{body}");
    }
    for (body, at) in [
        (
            format!("{}<w:p/>", row(&format!("{deleted}<w:p/>"))),
            "sections[0].blocks[0].rows[0].cells[0].blocks[0]",
        ),
        (
            format!("<w:p/>{}<w:p/>", mark("moveFrom", "")),
            "sections[0].blocks[1]",
        ),
        (
            format!("{deleted}{}<w:p/>", row("<w:p/>")),
            "sections[0].blocks[0]",
        ),
        (
            format!("{deleted}<w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt>"),
            "sections[0].blocks[0]",
        ),
        // Word removes the section break with the mark that holds it.
        (
            format!("{}<w:p/>", mark("del", "<w:sectPr/>")),
            "sections[0].blocks[0]",
        ),
    ] {
        assert_eq!(
            entries(&open(&body)),
            [format!("{at}: {message}")],
            "{body}"
        );
    }
    // A header's last paragraph, translated between two bodies, joins neither, and does
    // not stop the end of the first from joining the second.
    let header = (
        "header",
        "header1.xml",
        format!(r#"<w:hdr xmlns:w="{W}"><w:p/>{deleted}</w:hdr>"#),
    );
    let reference = r#"<w:headerReference w:type="default" r:id="rId0"/>"#;
    let body = format!("<w:p/><w:p/><w:sectPr>{reference}</w:sectPr>");
    assert!(entries(&with_parts(&body, std::slice::from_ref(&header))).is_empty());
    let body = format!(
        "{}<w:p/><w:sectPr>{reference}</w:sectPr>",
        mark("del", "<w:sectPr/>")
    );
    assert_eq!(
        entries(&with_parts(&body, &[header])),
        [format!("sections[0].blocks[0]: {message}")]
    );
    // So does a note's.
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{deleted}</w:footnote></w:footnotes>"#
    );
    let body = r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p><w:p/>"#;
    assert!(
        entries(&with_parts(
            body,
            &[("footnotes", "footnotes.xml", footnotes)]
        ))
        .is_empty()
    );
    // The note separators, translated after the last body, do not join its last
    // paragraph either.
    let separators = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#
    );
    let body = format!(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>{deleted}"#);
    assert!(
        entries(&with_parts(
            &body,
            &[("footnotes", "footnotes.xml", separators)]
        ))
        .is_empty()
    );
    // A row whose cells all end with a mark moved away (TC-table-rowDND.docx of
    // LibreOffice's tests, written by Word) or deleted, with nothing in its w:trPr.
    let row_message = "a table row deleted or moved away as a tracked change (w:del, or w:moveFrom on the marks of its cells) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one";
    for kind in ["moveFrom", "del"] {
        let gone = mark(kind, "");
        let body = format!(
            "<w:tbl><w:tr><w:tc>{gone}</w:tc><w:tc><w:p/>{gone}</w:tc></w:tr></w:tbl><w:p/>"
        );
        assert_eq!(
            entries(&open(&body)),
            [format!("sections[0].blocks[0].rows[0]: {row_message}")],
            "{kind}"
        );
    }
    // Not when a cell ends with a table after the deleted mark, which is listed as a mark
    // (a cell that ends with no paragraph gets one, which is listed too).
    let nested = row("<w:p/>");
    let body = format!("<w:tbl><w:tr><w:tc>{deleted}{nested}</w:tc></w:tr></w:tbl><w:p/>");
    let found = entries(&open(&body));
    assert_eq!(
        found.first(),
        Some(&format!(
            "sections[0].blocks[0].rows[0].cells[0].blocks[0]: {message}"
        ))
    );
    assert!(
        !found.iter().any(|entry| entry.contains("table row")),
        "{found:?}"
    );
}

#[test]
fn lists_rows_and_cells_deleted_as_tracked_changes_but_not_from_a_table_style() {
    // From the re-check of #326: a deleted row of a table with a style, whose row
    // properties the style's are laid under, and a cell deleted with w:cellDel; a table
    // style records no tracked change, so one written in it deletes nothing.
    let revision = r#"w:id="1" w:author="A" w:date="2026-01-01T00:00:00Z""#;
    let styles = (
        "styles",
        "styles.xml",
        format!(
            r#"<w:styles xmlns:w="{W}"><w:style w:type="table" w:styleId="Grid"><w:name w:val="Grid"/><w:trPr><w:del {revision}/></w:trPr><w:tcPr><w:cellDel {revision}/></w:tcPr><w:tblStylePr w:type="firstRow"><w:trPr><w:del {revision}/></w:trPr><w:tcPr><w:cellDel {revision}/></w:tcPr></w:tblStylePr></w:style></w:styles>"#
        ),
    );
    let table = |tr_pr: &str, tc_pr: &str| {
        format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="1000"/></w:tblGrid><w:tr><w:trPr>{tr_pr}</w:trPr><w:tc><w:p/></w:tc><w:tc><w:tcPr>{tc_pr}</w:tcPr><w:p/></w:tc></w:tr></w:tbl><w:p/>"#
        )
    };
    let entries = |body: &str| -> Vec<String> {
        translate(&with_parts(body, std::slice::from_ref(&styles)))
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    assert!(entries(&table("", "")).is_empty());
    assert_eq!(
        entries(&table(&format!("<w:del {revision}/>"), "")),
        [
            "sections[0].blocks[0].rows[0]: a table row deleted or moved away as a tracked change (w:del, or w:moveFrom on the marks of its cells) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one"
        ]
    );
    assert_eq!(
        entries(&table("", &format!("<w:cellDel {revision}/>"))),
        [
            "sections[0].blocks[0].rows[0].cells[1]: a table cell deleted as a tracked change (w:cellDel) is kept, where Word's PDF of the document without markup leaves it out, here and wherever else the document has one"
        ]
    );
}

#[test]
fn lists_nothing_for_what_is_off_and_follows_styles() {
    // Issue #303: a section or run feature that is off, empty or none is no entry; one a
    // style gives is, and direct formatting that turns it off wins.
    let styles = (
        "styles",
        "styles.xml",
        format!(
            r#"<w:styles xmlns:w="{W}"><w:style w:type="character" w:styleId="Embossed"><w:name w:val="Embossed"/><w:rPr><w:emboss/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Framed"><w:name w:val="Framed"/><w:pPr><w:framePr w:w="2000"/></w:pPr></w:style></w:styles>"#
        ),
    );
    let off = r#"<w:p><w:r><w:rPr><w:rStyle w:val="Embossed"/><w:emboss w:val="0"/><w:imprint w:val="false"/><w:em w:val="none"/><w:bdr w:val="none"/></w:rPr><w:t>x</w:t></w:r><w:r><w:rPr><w:bdr w:val="nil"/></w:rPr><w:t>x</w:t></w:r></w:p><w:p><w:pPr><w:bidi w:val="0"/></w:pPr></w:p><w:sectPr><w:pgBorders><w:top w:val="none"/><w:left w:val="nil"/></w:pgBorders><w:lnNumType w:countBy="0"/><w:textDirection w:val="lrTb"/><w:docGrid w:type="default" w:linePitch="360"/></w:sectPr>"#;
    let translation = translate(&with_parts(off, std::slice::from_ref(&styles)));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
    // What the styles give.
    let on = r#"<w:p><w:pPr><w:pStyle w:val="Framed"/></w:pPr><w:r><w:rPr><w:rStyle w:val="Embossed"/></w:rPr><w:t>x</w:t></w:r></w:p>"#;
    let translation = translate(&with_parts(on, &[styles]));
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message())
        .collect();
    assert_eq!(
        left_out,
        [
            "a text frame (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
            "embossed text (w:emboss) is drawn plain, here and wherever else the document has it",
        ]
    );
}

#[test]
fn lists_at_most_a_thousand_entries() {
    let drawings = r#"<w:r><w:drawing/></w:r>"#.repeat(1200);
    let document = open(&format!("<w:p>{drawings}</w:p>"));
    let translation = translate(&document);
    let left_out = translation.left_out();
    // 999 listed, and one counting the others.
    assert_eq!(left_out.len(), 1000);
    assert_eq!(left_out[999].message(), "201 more entries are not listed");
    assert_eq!(left_out[999].location().to_string(), "document");
    // What is listed once is counted too, once the list is full.
    let document = open(&format!(
        "<w:p>{drawings}<w:r><w:rPr><w:emboss/></w:rPr><w:t>x</w:t></w:r><w:r><w:rPr><w:emboss/></w:rPr><w:t>y</w:t></w:r></w:p>"
    ));
    let translation = translate(&document);
    let left_out = translation.left_out();
    assert_eq!(left_out.len(), 1000);
    assert_eq!(left_out[999].message(), "202 more entries are not listed");
}

#[test]
fn translates_paragraph_formatting() {
    let theme = format!(
        r#"<a:theme xmlns:a="{A}" name="T"><a:themeElements><a:clrScheme name="C"><a:dk1><a:srgbClr val="000000"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="111111"/></a:dk2><a:lt2><a:srgbClr val="EEEEEE"/></a:lt2><a:accent1><a:srgbClr val="4F81BD"/></a:accent1><a:accent2><a:srgbClr val="C0504D"/></a:accent2><a:accent3><a:srgbClr val="030303"/></a:accent3><a:accent4><a:srgbClr val="040404"/></a:accent4><a:accent5><a:srgbClr val="050505"/></a:accent5><a:accent6><a:srgbClr val="060606"/></a:accent6><a:hlink><a:srgbClr val="0000FF"/></a:hlink><a:folHlink><a:srgbClr val="800080"/></a:folHlink></a:clrScheme><a:fontScheme name="F"><a:majorFont><a:latin typeface="Major"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Minor"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="S"/></a:themeElements></a:theme>"#
    );
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading"><w:name w:val="Heading"/><w:pPr><w:keepNext/><w:pBdr><w:top w:val="double" w:sz="8" w:space="2" w:color="FF0000" w:themeColor="accent1"/><w:bottom w:val="none" w:sz="4"/></w:pBdr><w:shd w:val="clear" w:color="auto" w:fill="DDDDDD" w:themeFill="accent2"/><w:tabs><w:tab w:val="right" w:leader="dot" w:pos="9000"/><w:tab w:val="decimal" w:pos="4000"/></w:tabs><w:spacing w:before="240" w:after="120" w:line="360" w:lineRule="auto"/><w:ind w:left="720" w:right="360" w:hanging="360"/><w:contextualSpacing/><w:jc w:val="center"/><w:outlineLvl w:val="1"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Other"><w:name w:val="Other"/></w:style></w:styles>"#
    );
    let body = [
        r#"<w:p><w:pPr><w:pStyle w:val="Heading"/><w:tabs><w:tab w:val="clear" w:pos="4000"/></w:tabs></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Heading"/><w:spacing w:line="300" w:lineRule="exact"/><w:jc w:val="both"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Other"/><w:spacing w:line="280" w:lineRule="atLeast"/><w:jc w:val="right"/></w:pPr></w:p>"#,
        "<w:p/>",
        r#"<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#,
    ]
    .concat();
    let document = with_parts(
        &body,
        &[
            ("styles", "styles.xml", styles),
            ("theme", "theme/theme1.xml", theme),
        ],
    );
    let translation = translate(&document);
    let found = paragraphs(&translation);
    let heading = found[0].props();
    assert_eq!(heading.alignment(), ir::Alignment::Center);
    assert_eq!(
        heading.indent(),
        ir::Indent::default()
            .with_start(Pt(36.0))
            .with_end(Pt(18.0))
            .with_first_line(Pt(-18.0))
    );
    assert_eq!(
        heading.spacing(),
        ir::Spacing::default()
            .with_before(Pt(12.0))
            .with_after(Pt(6.0))
            .with_line(ir::LineSpacing::Multiple(1.5))
    );
    assert!(heading.keep_next() && heading.contextual_spacing());
    assert_eq!(heading.outline_level(), Some(1));
    // The cleared stop of the style is gone.
    assert_eq!(
        heading.tabs(),
        [ir::TabStop::default()
            .with_position(Pt(450.0))
            .with_kind(ir::TabKind::End)
            .with_leader(ir::TabLeader::Dot)]
    );
    // Theme colours are resolved; a border of style none is no border.
    let rgb =
        |red, green, blue| ir::ColorValue::Rgb(officewright_core::Color::rgb(red, green, blue));
    let borders = heading.borders();
    assert_eq!(
        borders.top(),
        Some(
            ir::Border::default()
                .with_style(ir::BorderStyle::Double)
                .with_width(Pt(1.0))
                .with_space(Pt(2.0))
                .with_color(rgb(0x4F, 0x81, 0xBD))
        )
    );
    assert_eq!(borders.bottom(), None);
    assert_eq!(
        heading.shading(),
        Some(ir::Shading::default().with_fill(rgb(0xC0, 0x50, 0x4D)))
    );
    let exact = found[1].props();
    assert_eq!(exact.alignment(), ir::Alignment::Both);
    assert_eq!(exact.spacing().line(), ir::LineSpacing::Exact(Pt(15.0)));
    let other = found[2].props();
    assert_eq!(other.alignment(), ir::Alignment::End);
    assert_eq!(other.spacing().line(), ir::LineSpacing::AtLeast(Pt(14.0)));
    // One key per paragraph style, for contextual spacing; a paragraph without w:pStyle
    // has the default style's.
    let keys: Vec<u32> = found
        .iter()
        .map(|paragraph| paragraph.props().style_key().value())
        .collect();
    assert_eq!(keys[0], keys[1]);
    assert!(keys[0] != keys[2] && keys[2] != keys[3] && keys[0] != keys[3]);
    // Naming the default style, or a style that does not exist, is the same style as
    // naming none; and no style's key is 0.
    assert_eq!((keys[4], keys[5]), (keys[3], keys[3]));
    assert!(keys.iter().all(|&key| key != 0));
    // Without any paragraph style, the key is 0.
    let plain = translate(&open("<w:p/>"));
    assert_eq!(paragraphs(&plain)[0].props().style_key().value(), 0);
}

#[test]
fn translates_lists_as_paragraphs_use_them() {
    let numbering = format!(
        r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:start w:val="3"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="right"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="lowerLetter"/><w:lvlRestart w:val="0"/><w:lvlText w:val="%1.%2)"/><w:suff w:val="space"/><w:isLgl/></w:lvl><w:lvl w:ilvl="3"><w:numFmt w:val="bullet"/><w:lvlText w:val="%1"/><w:lvlRestart w:val="2"/><w:suff w:val="nothing"/><w:rPr><w:b/><w:highlight w:val="yellow"/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride><w:lvlOverride w:ilvl="1"><w:lvl w:ilvl="1"><w:numFmt w:val="lowerRoman"/><w:lvlText w:val="(%2)"/></w:lvl></w:lvlOverride></w:num><w:num w:numId="3"><w:abstractNumId w:val="99"/></w:num></w:numbering>"#
    );
    let item = |instance: i64, level: i64| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{instance}"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#
        )
    };
    let body = [
        item(1, 0),
        item(1, 3),
        item(2, 0),
        item(2, 1),
        item(3, 0),
        item(1, 0),
    ]
    .concat();
    let document = with_parts(&body, &[("numbering", "numbering.xml", numbering)]);
    let translation = translate(&document);
    let ir = translation.document();
    let items: Vec<Option<ir::ListItem>> =
        paragraphs(&translation).iter().map(|p| p.list()).collect();
    let [
        Some(first),
        Some(bullet),
        Some(second),
        Some(roman),
        None,
        Some(again),
    ] = items[..]
    else {
        panic!("{items:?}");
    };
    // One IR instance per instance of the document.
    assert_eq!(first.instance(), again.instance());
    assert_eq!(first.instance(), bullet.instance());
    assert_ne!(first.instance(), second.instance());
    assert_eq!((first.level(), bullet.level(), roman.level()), (0, 3, 1));
    // The label of the bullet level is bold and highlighted: Word draws a level's
    // highlight (word-rules/E-list-label-rstyle.docx, case 02, #308).
    let (bullet_style, first_style) = (
        ir.run_style(bullet.label_style()).unwrap(),
        ir.run_style(first.label_style()).unwrap(),
    );
    assert!(bullet_style.bold() && bullet_style.highlight().is_some());
    assert!(!first_style.bold() && first_style.highlight().is_none());

    // Both instances use one definition.
    let one = ir.list_instance(first.instance()).unwrap();
    let two = ir.list_instance(second.instance()).unwrap();
    assert_eq!(one.definition(), two.definition());
    assert!(one.overrides().is_empty());
    let definition = ir.list(one.definition()).unwrap();
    let levels = definition.levels();
    // Levels up to the last one written; level 2, left out, is empty.
    assert_eq!(levels.len(), 4);
    use ir::LevelTextPart::{Literal, Placeholder};
    assert_eq!(
        levels[0],
        ir::Level::default()
            .with_start(3)
            .with_text([Placeholder(0), Literal(".".into())])
            .with_alignment(ir::LevelAlignment::End)
    );
    assert_eq!(
        levels[1],
        ir::Level::default()
            .with_format(ir::NumberFormat::LowerLetter)
            .with_restart(ir::Restart::Never)
            .with_text([
                Placeholder(0),
                Literal(".".into()),
                Placeholder(1),
                Literal(")".into())
            ])
            .with_suffix(ir::Suffix::Space)
            .with_legal(true)
    );
    assert_eq!(levels[2], ir::Level::default());
    // A bullet's text is shown as it is.
    assert_eq!(
        levels[3],
        ir::Level::default()
            .with_format(ir::NumberFormat::Bullet)
            .with_text([Literal("%1".into())])
            .with_restart(ir::Restart::AfterLevel(1))
            .with_suffix(ir::Suffix::Nothing)
    );
    // Instance 2's overrides: a start, and a replacement level.
    let overrides = two.overrides();
    assert_eq!(overrides.len(), 2);
    assert_eq!((overrides[0].level(), overrides[0].start()), (0, Some(5)));
    assert_eq!(overrides[0].replacement(), &None);
    assert_eq!(
        overrides[1].replacement(),
        &Some(
            ir::Level::default()
                .with_format(ir::NumberFormat::LowerRoman)
                .with_text([Literal("(".into()), Placeholder(1), Literal(")".into())])
        )
    );
}

#[test]
fn a_level_whose_template_shows_a_deeper_one_has_no_number_text_or_tab() {
    // word-rules/E-list-template-deeper.docx, #900: Word draws neither the label nor the tab,
    // and saves the level without numbers and text.
    let level = |level: u8, format: &str, text: &str| {
        format!(
            r#"<w:lvl w:ilvl="{level}"><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/></w:lvl>"#
        )
    };
    // On each side of the 256 characters the layout reads of a text.
    let long = |xs: usize| format!("%1.{}%9", "x".repeat(xs));
    let numbering = format!(
        r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="1">{}{}{}{}{}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="0">{}</w:lvlOverride><w:lvlOverride w:ilvl="1">{}</w:lvlOverride></w:num></w:numbering>"#,
        level(0, "decimal", "%1.%2"),
        level(1, "decimal", "%1.%2"),
        level(2, "bullet", "%9"),
        level(3, "decimal", &long(251)),
        level(4, "decimal", &long(253)),
        level(0, "decimal", "%1."),
        level(1, "decimal", "%3"),
    );
    let item = |instance: u8| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="{instance}"/></w:numPr></w:pPr></w:p>"#
        )
    };
    let body = [item(1), item(2)].concat();
    let document = with_parts(&body, &[("numbering", "numbering.xml", numbering)]);
    let translation = translate(&document);
    let ir = translation.document();
    let items: Vec<ir::ListItem> = paragraphs(&translation)
        .iter()
        .filter_map(|p| p.list())
        .collect();
    let instances = items.iter().map(|item| item.instance());
    let [one, two] = instances
        .map(|id| ir.list_instance(id).unwrap())
        .collect::<Vec<_>>()[..]
    else {
        panic!("{items:?}");
    };
    let unread = ir::Level::default()
        .with_format(ir::NumberFormat::None)
        .with_suffix(ir::Suffix::Nothing);
    let levels = ir.list(one.definition()).unwrap().levels();
    let left_out: Vec<bool> = levels.iter().map(|level| *level == unread).collect();
    assert_eq!(left_out, [true, false, false, true, true]);
    assert_eq!(levels[1].suffix(), ir::Suffix::Tab);
    let replaced: Vec<bool> = two
        .overrides()
        .iter()
        .map(|over| *over.replacement().as_ref().unwrap() == unread)
        .collect();
    assert_eq!(replaced, [false, true]);
}

#[test]
fn translates_settings_and_sections() {
    let settings = format!(
        r#"<w:settings xmlns:w="{W}"><w:evenAndOddHeaders/><w:defaultTabStop w:val="360"/><w:autoHyphenation/><w:consecutiveHyphenLimit w:val="2"/><w:hyphenationZone w:val="200"/><w:doNotHyphenateCaps/><w:footnotePr><w:pos w:val="sectEnd"/><w:numFmt w:val="upperLetter"/></w:footnotePr><w:endnotePr><w:pos w:val="sectEnd"/></w:endnotePr><w:compat><w:doNotExpandShiftReturn/><w:usePrinterMetrics/><w:noLeading w:val="0"/><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="14"/><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/><w:compatSetting w:name="differentiateMultirowTableHeaders" w:uri="http://schemas.microsoft.com/office/word" w:val="0"/></w:compat><w:decimalSymbol w:val=","/></w:settings>"#
    );
    let body = r#"<w:p><w:pPr><w:sectPr><w:footnotePr><w:pos w:val="beneathText"/><w:numStart w:val="2"/><w:numRestart w:val="eachPage"/></w:footnotePr><w:endnotePr><w:pos w:val="docEnd"/><w:numFmt w:val="decimal"/></w:endnotePr><w:type w:val="continuous"/><w:pgSz w:w="16838" w:h="11906" w:orient="landscape"/><w:pgMar w:top="1000" w:right="1100" w:bottom="1200" w:left="1300" w:header="400" w:footer="500" w:gutter="100"/><w:pgNumType w:fmt="lowerRoman" w:start="3"/><w:cols w:num="2" w:space="720" w:sep="1"/><w:titlePg/><w:vAlign w:val="center"/></w:sectPr></w:pPr></w:p><w:p/><w:sectPr><w:cols w:num="2" w:equalWidth="0"><w:col w:w="3000" w:space="400"/><w:col w:w="5000"/></w:cols></w:sectPr>"#;
    let document = with_parts(body, &[("settings", "settings.xml", settings)]);
    let translation = translate(&document);
    let ir = translation.document();
    let settings = ir.settings();
    assert_eq!(settings.compat_mode(), ir::CompatMode::Word2010);
    let flags: Vec<&str> = settings
        .compat_flags()
        .iter()
        .map(ir::CompatFlag::name)
        .collect();
    assert_eq!(
        flags,
        [
            "doNotExpandShiftReturn",
            "usePrinterMetrics",
            "enableOpenTypeFeatures"
        ]
    );
    assert_eq!(settings.default_tab_stop(), Pt(18.0));
    assert_eq!(settings.decimal_separator(), ',');
    assert!(settings.even_and_odd_headers());
    assert_eq!(
        settings.hyphenation(),
        ir::Hyphenation::default()
            .with_auto(true)
            .with_zone(Pt(10.0))
            .with_consecutive_limit(2)
            .with_hyphenate_caps(false)
    );

    let sections = ir.sections();
    assert_eq!(sections.len(), 2);
    let first = &sections[0];
    let page = first.page();
    assert_eq!(
        page.size(),
        officewright_core::PageSize::new(Pt(841.9), Pt(595.3))
    );
    assert_eq!(page.orientation(), ir::Orientation::Landscape);
    assert_eq!(
        page.margins(),
        ir::Margins::default()
            .with_top(Pt(50.0))
            .with_right(Pt(55.0))
            .with_bottom(Pt(60.0))
            .with_left(Pt(65.0))
            .with_header(Pt(20.0))
            .with_footer(Pt(25.0))
            .with_gutter(Pt(5.0))
    );
    assert_eq!(
        first.columns(),
        &ir::Columns::default()
            .with_count(2)
            .with_spacing(Pt(36.0))
            .with_separator(true)
    );
    assert_eq!(first.start(), ir::SectionStart::Continuous);
    assert!(first.title_page());
    assert_eq!(
        first.page_numbering(),
        &ir::PageNumbering::default()
            .with_format(ir::NumberFormat::LowerRoman)
            .with_start(Some(3))
    );
    assert_eq!(first.vertical_align(), ir::PageVerticalAlign::Center);
    // Footnotes: the section's position, start and restart, and none of the settings'
    // footnote properties: Word ignores their position (MS-OI29500 2.1.309 a) and their
    // number format too (`E-footnote-numbering-settings`, #579).
    assert_eq!(
        first.footnotes(),
        &ir::NoteProps::footnotes()
            .with_position(ir::NotePosition::BeneathText)
            .with_start(2)
            .with_restart(ir::NoteRestart::EachPage)
    );
    // Endnotes: the settings' position, not the section's (§17.11.22); the section's
    // number format.
    assert_eq!(
        first.endnotes(),
        &ir::NoteProps::endnotes()
            .with_position(ir::NotePosition::SectionEnd)
            .with_format(ir::NumberFormat::Decimal)
    );
    assert_eq!(first.blocks().len(), 1);

    // No page size: Letter; columns of their own widths.
    let last = &sections[1];
    assert_eq!(last.page().size(), officewright_core::PageSize::LETTER);
    assert_eq!(last.page().margins(), ir::Margins::default());
    assert_eq!(
        last.columns().widths(),
        [
            ir::Column::default()
                .with_width(Pt(150.0))
                .with_spacing(Pt(20.0)),
            ir::Column::default().with_width(Pt(250.0)),
        ]
    );
    assert_eq!(last.start(), ir::SectionStart::NextPage);
    // A section without its own: Word's defaults, not the settings' format.
    assert_eq!(last.footnotes(), &ir::NoteProps::footnotes());
    assert_eq!(
        last.endnotes(),
        &ir::NoteProps::endnotes().with_position(ir::NotePosition::SectionEnd)
    );
}

#[test]
fn translates_the_rest_of_paragraph_formatting() {
    let body = [
        r#"<w:p><w:pPr><w:keepLines/><w:pageBreakBefore/><w:widowControl w:val="0"/><w:wordWrap w:val="0"/><w:suppressAutoHyphens/><w:spacing w:before="100" w:beforeAutospacing="1"/><w:tabs><w:tab w:val="center" w:leader="hyphen" w:pos="2000"/></w:tabs><w:pBdr><w:between w:val="single" w:sz="4" w:space="1" w:color="000000" w:shadow="1"/></w:pBdr><w:jc w:val="distribute"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:jc w:val="lowKashida"/></w:pPr></w:p>"#,
        // A hanging indent in character units is a negative count of them.
        r#"<w:p><w:pPr><w:ind w:hangingChars="100"/></w:pPr></w:p>"#,
    ]
    .concat();
    let translation = translate(&open(&body));
    let found = paragraphs(&translation);
    let first = found[0].props();
    assert!(first.keep_lines() && first.page_break_before() && !first.widow_control());
    assert!(!first.word_wrap() && first.suppress_auto_hyphens());
    assert!(found[1].props().word_wrap() && !found[1].props().suppress_auto_hyphens());
    assert!(first.spacing().before_auto() && !first.spacing().after_auto());
    assert_eq!(
        first.tabs(),
        [ir::TabStop::default()
            .with_position(Pt(100.0))
            .with_kind(ir::TabKind::Center)
            .with_leader(ir::TabLeader::Hyphen)]
    );
    assert_eq!(
        first.borders().between(),
        Some(
            ir::Border::default()
                .with_width(Pt(0.5))
                .with_space(Pt(1.0))
                .with_color(ir::ColorValue::Rgb(officewright_core::Color::rgb(0, 0, 0)))
                .with_shadow(true)
        )
    );
    assert_eq!(first.alignment(), ir::Alignment::Distribute);
    assert_eq!(found[1].props().alignment(), ir::Alignment::Both);
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        ["sections[0].blocks[1]: the alignment lowKashida is laid out as justified",]
    );
    // A hanging indent of one character: the mark's size, 11 pt here.
    assert_eq!(found[2].props().indent().first_line(), Pt(-11.0));
    // Without the settings part, Word's default tab stop.
    assert_eq!(
        translation.document().settings().default_tab_stop(),
        Pt(36.0)
    );
}

#[test]
fn translates_every_run_style_property() {
    let body = r#"<w:p><w:r><w:rPr><w:rFonts w:hint="eastAsia"/><w:bCs/><w:iCs/><w:szCs w:val="30"/><w:dstrike/><w:rtl/><w:cs/><w:highlight w:val="darkCyan"/></w:rPr><w:t>a</w:t></w:r></w:p>"#;
    let translation = translate(&open(body));
    let id = style_of(&paragraphs(&translation)[0].inlines()[0]);
    let style = translation.document().run_style(id).unwrap();
    assert_eq!(style.fonts().hint(), ir::FontHint::EastAsia);
    assert!(style.bold_complex_script() && style.italic_complex_script());
    assert!(!style.bold() && !style.italic());
    assert_eq!(style.size_complex_script(), Pt(15.0));
    assert!(style.double_strike() && !style.strike());
    assert!(style.rtl() && style.complex_script());
    assert_eq!(
        style.highlight(),
        Some(officewright_core::Color::rgb(0x00, 0x80, 0x80))
    );
}

#[test]
fn assembles_fields_at_the_edges() {
    let begin = |style: &str| {
        format!(r#"<w:r><w:rPr>{style}</w:rPr><w:fldChar w:fldCharType="begin"/></w:r>"#)
    };
    let instruction = |text: &str| {
        format!(r#"<w:r><w:instrText xml:space="preserve">{text}</w:instrText></w:r>"#)
    };
    let separate = r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let body = [
        // The value of a field takes the style of its result's first piece, else that of
        // its beginning.
        format!(
            r#"<w:p>{}{}{separate}<w:r><w:rPr><w:b/></w:rPr><w:t>7</w:t></w:r><w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t>8</w:t></w:r>{end}{}{}{end}</w:p>"#,
            begin("<w:i/>"),
            instruction("PAGE \\* roman \\* arabic"),
            begin("<w:i/>"),
            instruction("NUMPAGES \\* Ordinal"),
        ),
        // Two fields open at the paragraph's end: closed there, the inner result part of
        // the outer one's.
        format!(
            r#"<w:p>{}{}{separate}{}{}{}{separate}{}</w:p>"#,
            begin(""),
            instruction("PAGE"),
            text_run("1"),
            begin(""),
            instruction("NUMPAGES"),
            text_run("2"),
        ),
        // A page number inside a field is left out; a carriage return in text is a
        // space; breaks clear to the left and to the right.
        format!(
            r#"<w:p><w:fldSimple w:instr="TIME"><w:r><w:pgNum/></w:r><w:r><w:t>12:00</w:t></w:r></w:fldSimple>{}{}{separate}<w:r><w:pgNum/></w:r>{end}<w:r><w:t>a&#13;b</w:t><w:br w:clear="left"/><w:br w:clear="right"/><w:sym w:font="Segoe" w:char="1F600"/></w:r></w:p>"#,
            begin(""),
            instruction("SECTIONPAGES"),
        ),
    ]
    .concat();
    let translation = translate(&open(&body));
    let ir = translation.document();
    let found = paragraphs(&translation);
    let ir::Inline::Field(page) = &found[0].inlines()[0] else {
        panic!("a field");
    };
    // The first piece's style, not the second's.
    let bold = ir.run_style(page.style()).unwrap();
    assert!(bold.bold() && !bold.italic() && bold.underline().is_none());
    // Of two number formats, the first counts.
    assert_eq!(page.format(), &Some(ir::NumberFormat::LowerRoman));
    let ir::Inline::Field(pages) = &found[0].inlines()[1] else {
        panic!("a field");
    };
    assert!(ir.run_style(pages.style()).unwrap().italic());
    assert_eq!(pages.format(), &Some(ir::NumberFormat::Ordinal));
    assert_eq!(
        contents(&translation)[1],
        ["field Page None [text 1, text 2]"]
    );
    assert_eq!(
        contents(&translation)[2],
        [
            "field Other(\"TIME\") None [text 12:00]",
            "field SectionPages None []",
            "text a b",
            "break Line(Left)",
            "break Line(Right)",
        ]
    );
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(
        left_out,
        [
            "a page number (w:pgNum) inside a field is left out",
            "a page number (w:pgNum) inside a field is left out",
            "a symbol beyond U+FFFF (1F600) is left out",
        ]
    );
}

#[test]
fn bounds_what_long_names_and_tags_copy() {
    // A font name and a language tag far longer than any are copied cut, or not at all,
    // into each symbol and run style: memory stays in proportion to the document.
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{}"/><w:lang w:val="{}" w:eastAsia="{}" w:bidi="{}"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#,
        "A".repeat(1000),
        "l".repeat(100),
        "e".repeat(65),
        "b".repeat(65)
    );
    let body = r#"<w:p><w:r><w:sym w:char="F020"/><w:sym w:char="F021"/></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>b</w:t></w:r></w:p>"#;
    let document = with_parts(body, &[("styles", "styles.xml", styles)]);
    let translation = translate(&document);
    let ir = translation.document();
    for inline in paragraphs(&translation)[0].inlines() {
        let style = match inline {
            ir::Inline::Symbol { font, style, .. } => {
                assert_eq!(font.len(), 256);
                *style
            }
            inline => style_of(inline),
        };
        let style = ir.run_style(style).unwrap();
        assert_eq!(style.fonts().ascii().len(), 256);
        let language = style.language();
        assert_eq!(
            (language.latin(), language.east_asia(), language.bidi()),
            (None, None, None)
        );
    }
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert!(left_out.contains(&"a language tag of more than 64 bytes is left out"));
    assert!(left_out.contains(&"a font name of more than 256 bytes is cut"));
    // A tag of 64 bytes is passed on.
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="{}"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#,
        "l".repeat(64)
    );
    let document = with_parts(
        "<w:p><w:r><w:t>c</w:t></w:r></w:p>",
        &[("styles", "styles.xml", styles)],
    );
    let translation = translate(&document);
    let style = translation
        .document()
        .run_style(style_of(&paragraphs(&translation)[0].inlines()[0]))
        .unwrap();
    assert_eq!(style.language().latin().map(str::len), Some(64));
}

#[test]
fn translates_the_rest_of_settings_and_sections() {
    let settings = format!(
        r#"<w:settings xmlns:w="{W}"><w:compat><w:usePrinterMetrics/><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="13"/><w:compatSetting w:name="usePrinterMetrics" w:uri="http://schemas.microsoft.com/office/word" w:val="true"/><w:compatSetting w:name="overrideTableStyleFontSizeAndJustification" w:uri="http://schemas.microsoft.com/office/word" w:val="on"/><w:compatSetting w:name="doNotFlipMirrorIndents" w:uri="http://schemas.microsoft.com/office/word" w:val="false"/><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="off"/><w:noLeading/><w:noLeading w:val="0"/><w:doNotExpandShiftReturn/><w:doNotExpandShiftReturn/></w:compat></w:settings>"#
    );
    let body = r#"<w:p/><w:sectPr><w:type w:val="evenPage"/><w:pgNumType w:chapStyle="2" w:chapSep="colon"/><w:cols w:space="1080"/></w:sectPr>"#;
    let document = with_parts(body, &[("settings", "settings.xml", settings)]);
    let translation = translate(&document);
    let ir = translation.document();
    assert_eq!(ir.settings().compat_mode(), ir::CompatMode::Word2007);
    // A flag given twice is passed once; "true" and "on" are on, "false" and "off" off;
    // of a legacy option written twice, the last value counts (noLeading is switched off
    // again).
    let flags: Vec<&str> = ir
        .settings()
        .compat_flags()
        .iter()
        .map(ir::CompatFlag::name)
        .collect();
    assert_eq!(
        flags,
        [
            "usePrinterMetrics",
            "doNotExpandShiftReturn",
            "overrideTableStyleFontSizeAndJustification"
        ]
    );
    let section = &ir.sections()[0];
    assert_eq!(section.start(), ir::SectionStart::EvenPage);
    assert_eq!(section.page_numbering().chapter_style(), Some(2));
    assert_eq!(section.columns().spacing(), Pt(54.0));
}

#[test]
fn translates_list_overrides_links_and_restarts() {
    let level = |ilvl: u8, extra: &str| {
        format!(
            r#"<w:lvl w:ilvl="{ilvl}"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%{}."/>{extra}</w:lvl>"#,
            ilvl + 1
        )
    };
    let numbering = format!(
        r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="1"><w:numStyleLink w:val="Outline"/></w:abstractNum><w:abstractNum w:abstractNumId="2"><w:styleLink w:val="Outline"/>{}{}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="8"><w:startOverride w:val="4"/></w:lvlOverride><w:lvlOverride w:ilvl="9"><w:startOverride w:val="4"/></w:lvlOverride><w:lvlOverride w:ilvl="1"><w:lvl w:ilvl="1"><w:start w:val="6"/><w:lvlRestart w:val="0"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%2"/></w:lvl></w:lvlOverride></w:num><w:num w:numId="2"><w:abstractNumId w:val="2"/></w:num></w:numbering>"#,
        level(0, r#"<w:lvlJc w:val="center"/><w:lvlRestart w:val="8"/>"#),
        level(1, ""),
    );
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="numbering" w:styleId="Outline"><w:name w:val="Outline"/><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    let item =
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#;
    let document = with_parts(
        item,
        &[
            ("numbering", "numbering.xml", numbering),
            ("styles", "styles.xml", styles),
        ],
    );
    let translation = translate(&document);
    let ir = translation.document();
    let list = paragraphs(&translation)[0].list().unwrap();
    let instance = ir.list_instance(list.instance()).unwrap();
    // The instance's definition links to a numbering style: the levels are those of the
    // definition the style's instance uses.
    let definition = ir.list(instance.definition()).unwrap();
    let first = &definition.levels()[0];
    assert_eq!(first.alignment(), ir::LevelAlignment::Center);
    // Word takes 0 to 7 for w:lvlRestart: 8 is the default.
    assert_eq!(first.restart(), ir::Restart::Default);
    assert_eq!(definition.levels().len(), 2);
    // Overrides of levels 0 to 8 only; a replacing level keeps the IR's start and
    // restart, which Word ignores.
    let overrides: Vec<u8> = instance
        .overrides()
        .iter()
        .map(ir::LevelOverride::level)
        .collect();
    assert_eq!(overrides, [8, 1]);
    let replacement = instance.overrides()[1].replacement().as_ref().unwrap();
    assert_eq!(replacement.format(), &ir::NumberFormat::UpperRoman);
    assert_eq!(
        (replacement.start(), replacement.restart()),
        (0, ir::Restart::Default)
    );
}

/// The work the translation does on this thread while `f` runs, of the kind `kind`
/// picks.
pub(super) fn work_of<T>(
    kind: fn(crate::layout::Work) -> usize,
    f: impl FnOnce() -> T,
) -> (T, usize) {
    let before = kind(crate::layout::WORK.get());
    let result = f();
    (result, kind(crate::layout::WORK.get()) - before)
}

#[test]
fn adds_each_inline_of_nested_fields_once() {
    // 20,000 fields, each in the result of the one before: every inline is added once,
    // not moved into each field around it (which took quadratic time).
    const DEPTH: usize = 20_000;
    let begin = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>PAGE</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{}"#,
        text_run("x")
    );
    let body = format!(
        "<w:p>{}{}</w:p>",
        begin.repeat(DEPTH),
        r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#.repeat(DEPTH)
    );
    let document = open(&body);
    let (translation, work) = work_of(|work| work.inlines, || document.to_layout_ir());
    assert!(work <= 2 * DEPTH, "{work} inlines added for {DEPTH} fields");
    let inlines = paragraphs(&translation)[0].inlines();
    let [ir::Inline::Field(field)] = inlines else {
        panic!("one field");
    };
    assert_eq!(field.result().len(), DEPTH);
}

#[test]
fn shares_run_styles_of_long_names_comparing_bounded_parts() {
    // 400 runs, each with its own copy of four font names of 2,000 characters: they share
    // one run style, and comparing them looks at the cut names only (comparing the whole
    // names would take 16,000 bytes a run).
    const RUNS: usize = 400;
    let name = "N".repeat(2_000);
    let run = format!(
        r#"<w:r><w:rPr><w:rFonts w:ascii="{name}" w:hAnsi="{name}" w:eastAsia="{name}" w:cs="{name}"/></w:rPr><w:t>x</w:t></w:r>"#
    );
    let document = open(&format!("<w:p>{}</w:p>", run.repeat(RUNS)));
    let (translation, work) = work_of(|work| work.compared, || document.to_layout_ir());
    let styles: std::collections::HashSet<ir::RunStyleId> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(style_of)
        .collect();
    assert_eq!(styles.len(), 1);
    // At most seven names and tags of 256 bytes per key, of each run and the mark.
    assert!(work <= (RUNS + 1) * 7 * 256, "{work} bytes looked up");
}

#[test]
fn passes_compatibility_flags_once_with_one_lookup_each() {
    // 30,000 settings of distinct names and one written 30,000 times: each is looked up
    // once (a scan of the flags so far took quadratic time).
    const SETTINGS: usize = 30_000;
    let mut compat = String::new();
    for n in 0..SETTINGS {
        compat.push_str(&format!(
            r#"<w:compatSetting w:name="s{n}" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/><w:compatSetting w:name="again" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#
        ));
    }
    let settings =
        format!(r#"<w:settings xmlns:w="{W}"><w:compat>{compat}</w:compat></w:settings>"#);
    let document = with_parts("<w:p/>", &[("settings", "settings.xml", settings)]);
    let (translation, work) = work_of(|work| work.flags, || document.to_layout_ir());
    let flags = translation.document().settings().compat_flags();
    assert_eq!(flags.len(), SETTINGS + 1);
    assert!(work <= 2 * SETTINGS + 64, "{work} lookups");
}

#[test]
fn looks_fonts_up_with_bounded_folding() {
    // A font table of 200 names of 500 characters and 2,000 run styles whose East Asian
    // font has a name of 100,000 characters: the table is folded to lower case once, and
    // each lookup folds the cut name only.
    let fonts: String = (0..200)
        .map(|n| format!(r#"<w:font w:name="F{n:03}{}"/>"#, "x".repeat(496)))
        .collect();
    let fonts = format!(r#"<w:fonts xmlns:w="{W}">{fonts}</w:fonts>"#);
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:eastAsia="{}"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#,
        "E".repeat(100_000)
    );
    let runs: String = (0..2000)
        .map(|n| {
            format!(
                r#"<w:r><w:rPr><w:sz w:val="{}"/><w:spacing w:val="{}"/></w:rPr><w:t>x</w:t></w:r>"#,
                2 + n % 1000,
                n / 1000
            )
        })
        .collect();
    let before = crate::model::FOLDED.get();
    let document = with_parts(
        &format!("<w:p>{runs}</w:p>"),
        &[
            ("styles", "styles.xml", styles),
            ("fontTable", "fontTable.xml", fonts),
        ],
    );
    let translation = translate(&document);
    let folded = crate::model::FOLDED.get() - before;
    assert_eq!(translation.document().sections()[0].blocks().len(), 1);
    assert!(folded <= 200 * 500 + 2_001 * 256, "{folded} bytes folded");
}

#[test]
fn takes_a_fields_style_only_from_what_its_result_shows() {
    // PAGE's result holds an IF field whose instruction holds a field with a bold result:
    // that is not shown, so PAGE takes its style from the IF field's result, "y", plain.
    let field_char = |kind: &str| format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#);
    let instruction = |text: &str| {
        format!(r#"<w:r><w:instrText xml:space="preserve">{text}</w:instrText></w:r>"#)
    };
    let body = [
        "<w:p>".to_owned(),
        field_char("begin"),
        instruction("PAGE"),
        field_char("separate"),
        field_char("begin"),
        instruction("IF "),
        field_char("begin"),
        instruction("NUMPAGES"),
        field_char("separate"),
        r#"<w:r><w:rPr><w:b/></w:rPr><w:t>x</w:t></w:r>"#.to_owned(),
        field_char("end"),
        field_char("separate"),
        text_run("y"),
        field_char("end"),
        field_char("end"),
        "</w:p>".to_owned(),
    ]
    .concat();
    let translation = translate(&open(&body));
    let [ir::Inline::Field(page)] = paragraphs(&translation)[0].inlines() else {
        panic!("one field");
    };
    assert_eq!(page.kind(), &ir::FieldKind::Page);
    let style = translation.document().run_style(page.style()).unwrap();
    assert!(!style.bold());
    assert_eq!(
        page.result().iter().map(describe).collect::<Vec<_>>(),
        ["text y"]
    );
}

#[test]
fn builds_each_run_style_once() {
    // 2,000 empty paragraphs and a run of one format, under defaults whose names are long
    // and not ASCII: the run style is built once, and every other mark and run finds it
    // by its key, without building it again (which took 18 µs a paragraph).
    let euro = "€".repeat(1000);
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{euro}" w:hAnsi="{euro}" w:eastAsia="{euro}" w:cs="{euro}"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );
    let body = format!(
        "{}<w:p><w:r><w:t>x</w:t></w:r></w:p>",
        "<w:p/>".repeat(2_000)
    );
    let document = with_parts(&body, &[("styles", "styles.xml", styles)]);
    let (translation, built) = work_of(|work| work.built, || document.to_layout_ir());
    assert_eq!(built, 1);
    let marks: std::collections::HashSet<ir::RunStyleId> = paragraphs(&translation)
        .iter()
        .map(|paragraph| paragraph.mark())
        .collect();
    assert_eq!(marks.len(), 1);
}

#[test]
fn takes_a_fields_style_from_an_inner_fields_result() {
    let field_char = |kind: &str| format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#);
    let instruction = |text: &str| {
        format!(r#"<w:r><w:instrText xml:space="preserve">{text}</w:instrText></w:r>"#)
    };
    let body = [
        "<w:p>".to_owned(),
        // PAGE's result starts with NUMPAGES's, bold.
        field_char("begin"),
        instruction("PAGE"),
        field_char("separate"),
        field_char("begin"),
        instruction("NUMPAGES"),
        field_char("separate"),
        r#"<w:r><w:rPr><w:b/></w:rPr><w:t>x</w:t></w:r>"#.to_owned(),
        field_char("end"),
        field_char("end"),
        "</w:p><w:p>".to_owned(),
        // SECTIONPAGES's result holds a field that ends without a separator, then an
        // italic piece, which gives SECTIONPAGES its style.
        field_char("begin"),
        instruction("SECTIONPAGES"),
        field_char("separate"),
        field_char("begin"),
        instruction("TIME"),
        field_char("end"),
        r#"<w:r><w:rPr><w:i/></w:rPr><w:t>y</w:t></w:r>"#.to_owned(),
        field_char("end"),
        "</w:p>".to_owned(),
    ]
    .concat();
    let translation = translate(&open(&body));
    let ir = translation.document();
    let found = paragraphs(&translation);
    let [ir::Inline::Field(page)] = found[0].inlines() else {
        panic!("one field");
    };
    assert!(ir.run_style(page.style()).unwrap().bold());
    let [ir::Inline::Field(pages)] = found[1].inlines() else {
        panic!("one field");
    };
    assert!(ir.run_style(pages.style()).unwrap().italic());
}

#[test]
fn lists_each_cut_name_and_tag() {
    // One document per attribute whose value is longer than the IR keeps.
    let long_name = "N".repeat(300);
    let long_tag = "t".repeat(80);
    let cases = [
        (
            format!(r#"<w:rFonts w:ascii="{long_name}"/>"#),
            "a font name of more than 256 bytes is cut",
        ),
        (
            format!(r#"<w:rFonts w:hAnsi="{long_name}"/>"#),
            "a font name of more than 256 bytes is cut",
        ),
        (
            format!(r#"<w:rFonts w:eastAsia="{long_name}"/>"#),
            "a font name of more than 256 bytes is cut",
        ),
        (
            format!(r#"<w:rFonts w:cs="{long_name}"/>"#),
            "a font name of more than 256 bytes is cut",
        ),
        (
            format!(r#"<w:lang w:val="{long_tag}"/>"#),
            "a language tag of more than 64 bytes is left out",
        ),
        (
            format!(r#"<w:lang w:eastAsia="{long_tag}"/>"#),
            "a language tag of more than 64 bytes is left out",
        ),
        (
            format!(r#"<w:lang w:bidi="{long_tag}"/>"#),
            "a language tag of more than 64 bytes is left out",
        ),
    ];
    for (properties, message) in cases {
        let body = format!(r#"<w:p><w:r><w:rPr>{properties}</w:rPr><w:t>x</w:t></w:r></w:p>"#);
        let translation = translate(&open(&body));
        let left_out: Vec<&str> = translation
            .left_out()
            .iter()
            .map(ReportEntry::message)
            .collect();
        assert_eq!(left_out, [message], "{properties}");
    }
    // A symbol's own font.
    let body = format!(r#"<w:p><w:r><w:sym w:font="{long_name}" w:char="F020"/></w:r></w:p>"#);
    let translation = translate(&open(&body));
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(left_out, ["a font name of more than 256 bytes is cut"]);
    let ir::Inline::Symbol { font, .. } = &paragraphs(&translation)[0].inlines()[0] else {
        panic!("a symbol");
    };
    assert_eq!(font.len(), 256);
}

#[test]
fn gives_runs_that_differ_in_one_property_different_run_styles() {
    // For each property of a run style, two runs that differ in it alone get different
    // run styles: the key that shares styles leaves none of them out.
    let pairs = [
        ("", r#"<w:color w:val="FF0000"/>"#),
        (
            r#"<w:u w:val="single"/>"#,
            r#"<w:u w:val="single" w:color="00FF00"/>"#,
        ),
        ("", r#"<w:u w:val="double"/>"#),
        ("", r#"<w:rFonts w:hint="eastAsia"/>"#),
        ("", r#"<w:rFonts w:hint="cs"/>"#),
        ("", r#"<w:rFonts w:ascii="A"/>"#),
        ("", r#"<w:rFonts w:hAnsi="A"/>"#),
        ("", r#"<w:rFonts w:eastAsia="A"/>"#),
        ("", r#"<w:rFonts w:cs="A"/>"#),
        ("", r#"<w:lang w:val="de-DE"/>"#),
        ("", r#"<w:lang w:eastAsia="ja-JP"/>"#),
        ("", r#"<w:lang w:bidi="ar-SA"/>"#),
        ("", r#"<w:kern w:val="24"/>"#),
        ("", r#"<w:position w:val="4"/>"#),
        ("", r#"<w:spacing w:val="20"/>"#),
        ("", r#"<w:w w:val="80"/>"#),
        ("", r#"<w:vertAlign w:val="subscript"/>"#),
        ("", r#"<w:highlight w:val="yellow"/>"#),
        ("", r#"<w:sz w:val="30"/>"#),
        ("", r#"<w:szCs w:val="30"/>"#),
        ("", r#"<w:shd w:val="clear" w:fill="00FF00"/>"#),
        ("", "<w:b/>"),
        ("", "<w:i/>"),
        ("", "<w:bCs/>"),
        ("", "<w:iCs/>"),
        ("", "<w:cs/>"),
        ("", "<w:rtl/>"),
        ("", "<w:strike/>"),
        ("", "<w:dstrike/>"),
        ("", "<w:caps/>"),
        ("", "<w:smallCaps/>"),
        ("", "<w:vanish/>"),
        ("", r#"<w14:ligatures w14:val="standard"/>"#),
        ("", r#"<w14:ligatures w14:val="historical"/>"#),
        ("", "<w14:cntxtAlts/>"),
        // Values against values, not against none.
        (
            r#"<w14:ligatures w14:val="standard"/>"#,
            r#"<w14:ligatures w14:val="historical"/>"#,
        ),
        (
            r#"<w14:ligatures w14:val="historical"/>"#,
            r#"<w14:ligatures w14:val="discretional"/>"#,
        ),
        (
            r#"<w:color w:val="FF0000"/>"#,
            r#"<w:color w:val="00FF00"/>"#,
        ),
        (
            r#"<w:u w:val="single" w:color="FF0000"/>"#,
            r#"<w:u w:val="single" w:color="00FF00"/>"#,
        ),
        (r#"<w:u w:val="single"/>"#, r#"<w:u w:val="dotted"/>"#),
        (
            r#"<w:rFonts w:hint="eastAsia"/>"#,
            r#"<w:rFonts w:hint="cs"/>"#,
        ),
        (r#"<w:rFonts w:ascii="A"/>"#, r#"<w:rFonts w:ascii="B"/>"#),
        (
            r#"<w:rFonts w:eastAsia="A"/>"#,
            r#"<w:rFonts w:eastAsia="B"/>"#,
        ),
        (r#"<w:lang w:val="de-DE"/>"#, r#"<w:lang w:val="fr-FR"/>"#),
        (
            r#"<w:lang w:eastAsia="ja-JP"/>"#,
            r#"<w:lang w:eastAsia="ko-KR"/>"#,
        ),
        (r#"<w:lang w:bidi="ar-SA"/>"#, r#"<w:lang w:bidi="he-IL"/>"#),
        (r#"<w:kern w:val="24"/>"#, r#"<w:kern w:val="28"/>"#),
        (r#"<w:position w:val="4"/>"#, r#"<w:position w:val="6"/>"#),
        (r#"<w:position w:val="4"/>"#, r#"<w:spacing w:val="4"/>"#),
        (r#"<w:spacing w:val="20"/>"#, r#"<w:spacing w:val="40"/>"#),
        (r#"<w:w w:val="80"/>"#, r#"<w:w w:val="90"/>"#),
        (
            r#"<w:vertAlign w:val="subscript"/>"#,
            r#"<w:vertAlign w:val="superscript"/>"#,
        ),
        (
            r#"<w:highlight w:val="yellow"/>"#,
            r#"<w:highlight w:val="green"/>"#,
        ),
        (r#"<w:sz w:val="30"/>"#, r#"<w:sz w:val="32"/>"#),
        (
            r#"<w:sz w:val="30"/>"#,
            r#"<w:sz w:val="30"/><w:szCs w:val="32"/>"#,
        ),
        (
            r#"<w:shd w:val="clear" w:fill="00FF00"/>"#,
            r#"<w:shd w:val="clear" w:fill="0000FF"/>"#,
        ),
        (
            r#"<w:color w:val="FF0000"/>"#,
            r#"<w:u w:val="single" w:color="FF0000"/>"#,
        ),
    ];
    for (a, b) in pairs {
        let body = format!(
            r#"<w:p><w:r><w:rPr>{a}</w:rPr><w:t>a</w:t></w:r><w:r><w:rPr>{b}</w:rPr><w:t>b</w:t></w:r></w:p>"#
        );
        // OpenType features on, so that ligatures and alternates count.
        let translation = translate(&open_type(&body));
        let inlines = paragraphs(&translation)[0].inlines();
        let (first, second) = (style_of(&inlines[0]), style_of(&inlines[1]));
        assert_ne!(first, second, "{b}");
        let ir = translation.document();
        assert_ne!(ir.run_style(first), ir.run_style(second), "{b}");
    }
}

#[test]
fn shares_run_styles_across_properties_the_ir_does_not_keep() {
    // Properties the IR does not keep do not split run styles, which would also split
    // the layout's shaping runs.
    for other in [
        "<w:noProof/>",
        "<w:webHidden/>",
        "<w:outline/>",
        "<w:shadow/>",
        "<w:emboss/>",
        "<w:imprint/>",
        "<w:specVanish/>",
        r#"<w:rStyle w:val="Missing"/>"#,
        // Values the IR takes as none.
        r#"<w:rFonts w:hint="default"/>"#,
        r#"<w:u w:val="none" w:color="FF0000"/>"#,
        r#"<w:highlight w:val="none"/>"#,
        // Without enableOpenTypeFeatures, which these documents leave off.
        r#"<w14:ligatures w14:val="all"/>"#,
        "<w14:cntxtAlts/>",
    ] {
        let body = format!(
            r#"<w:p><w:r><w:t>a</w:t></w:r><w:r><w:rPr>{other}</w:rPr><w:t>b</w:t></w:r></w:p>"#
        );
        let translation = translate(&open(&body));
        let inlines = paragraphs(&translation)[0].inlines();
        assert_eq!(style_of(&inlines[0]), style_of(&inlines[1]), "{other}");
    }
}

#[test]
fn cuts_names_in_a_bounded_number_of_steps() {
    // 2,000 runs under defaults whose names have 100,000 characters: each cut tries a few
    // places from the 256th byte back, not every place of the name.
    let name = "N".repeat(100_000);
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{name}" w:hAnsi="{name}" w:eastAsia="{name}" w:cs="{name}"/></w:rPr></w:rPrDefault></w:docDefaults></w:styles>"#
    );
    let body = format!("<w:p>{}</w:p>", "<w:r><w:t>x</w:t></w:r>".repeat(2_000));
    let document = with_parts(&body, &[("styles", "styles.xml", styles)]);
    let (_, steps) = work_of(|work| work.cut_steps, || document.to_layout_ir());
    // At most four tries per name (a character has at most four bytes), four names per
    // key, a key for each run and the mark, and a cut for each name of the style built.
    assert!(steps <= (2_001 + 1) * 4 * 4, "{steps} steps");
}

#[test]
fn cuts_names_and_tags_only_past_their_bounds() {
    let report = |properties: &str| {
        let body = format!(r#"<w:p><w:r><w:rPr>{properties}</w:rPr><w:t>x</w:t></w:r></w:p>"#);
        let translation = translate(&open(&body));
        translation
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect::<Vec<_>>()
    };
    let name = |length: usize| format!(r#"<w:rFonts w:ascii="{}"/>"#, "N".repeat(length));
    let tag = |length: usize| format!(r#"<w:lang w:val="{}"/>"#, "t".repeat(length));
    assert!(report(&name(256)).is_empty());
    assert_eq!(
        report(&name(257)),
        ["a font name of more than 256 bytes is cut"]
    );
    // A name of 257 bytes after one of 256 that it starts with: their cut names are
    // the same, but only the second was cut, so it gets a style of its own, and the cut
    // is listed.
    let body = format!(
        r#"<w:p><w:r><w:rPr>{}</w:rPr><w:t>a</w:t></w:r><w:r><w:rPr>{}</w:rPr><w:t>b</w:t></w:r></w:p>"#,
        name(256),
        name(257)
    );
    let translation = translate(&open(&body));
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(left_out, ["a font name of more than 256 bytes is cut"]);
    assert!(report(&tag(64)).is_empty());
    assert_eq!(
        report(&tag(65)),
        ["a language tag of more than 64 bytes is left out"]
    );
}

#[test]
fn keeps_names_and_tags_apart_in_any_combination() {
    // Names and tags come back in new combinations: each run style has its own, however
    // the table of strings numbers them.
    let runs = [
        ("A", "de-DE"),
        ("B", "fr-FR"),
        ("A", "fr-FR"),
        ("B", "de-DE"),
        ("A", "de-DE"),
        ("C", "it-IT"),
        ("B", "fr-FR"),
    ];
    let body: String = runs
        .iter()
        .map(|(name, tag)| {
            format!(
                r#"<w:r><w:rPr><w:rFonts w:ascii="{name}"/><w:lang w:val="{tag}"/></w:rPr><w:t>x</w:t></w:r>"#
            )
        })
        .collect();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    let ir = translation.document();
    let found: Vec<(String, Option<String>)> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| {
            let style = ir.run_style(style_of(inline)).unwrap();
            (
                style.fonts().ascii().to_owned(),
                style.language().latin().map(str::to_owned),
            )
        })
        .collect();
    let expected: Vec<(String, Option<String>)> = runs
        .iter()
        .map(|(name, tag)| ((*name).to_owned(), Some((*tag).to_owned())))
        .collect();
    assert_eq!(found, expected);
    // Two names first met in one run, then swapped in the next.
    let body = r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="P" w:hAnsi="Q"/></w:rPr><w:t>x</w:t></w:r><w:r><w:rPr><w:rFonts w:ascii="Q" w:hAnsi="P"/></w:rPr><w:t>y</w:t></w:r></w:p>"#;
    let translation = translate(&open(body));
    let ir = translation.document();
    let fonts: Vec<(String, String)> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| {
            let fonts = ir.run_style(style_of(inline)).unwrap().fonts().clone();
            (fonts.ascii().to_owned(), fonts.high_ansi().to_owned())
        })
        .collect();
    assert_eq!(
        fonts,
        [
            ("P".to_owned(), "Q".to_owned()),
            ("Q".to_owned(), "P".to_owned())
        ]
    );
}

#[test]
fn tells_apart_long_names_and_on_off_properties_that_look_alike() {
    // Names that differ only past their first 32 bytes, and two on/off properties.
    let shared = "X".repeat(40);
    let pairs = [
        (
            format!(r#"<w:rFonts w:ascii="{shared}a"/>"#),
            format!(r#"<w:rFonts w:ascii="{shared}b"/>"#),
        ),
        ("<w:b/>".to_owned(), "<w:caps/>".to_owned()),
        ("<w:i/>".to_owned(), "<w:smallCaps/>".to_owned()),
        ("<w:strike/>".to_owned(), "<w:vanish/>".to_owned()),
    ];
    for (a, b) in pairs {
        let body = format!(
            r#"<w:p><w:r><w:rPr>{a}</w:rPr><w:t>a</w:t></w:r><w:r><w:rPr>{b}</w:rPr><w:t>b</w:t></w:r></w:p>"#
        );
        let translation = translate(&open(&body));
        let inlines = paragraphs(&translation)[0].inlines();
        let ir = translation.document();
        assert_ne!(
            ir.run_style(style_of(&inlines[0])),
            ir.run_style(style_of(&inlines[1])),
            "{a} {b}"
        );
    }
}

#[test]
fn lists_a_cut_once_for_runs_that_share_a_style() {
    let name = "N".repeat(300);
    let run = format!(r#"<w:r><w:rPr><w:rFonts w:ascii="{name}"/></w:rPr><w:t>x</w:t></w:r>"#);
    let translation = translate(&open(&format!("<w:p>{}</w:p>", run.repeat(3))));
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(left_out, ["a font name of more than 256 bytes is cut"]);
}

/// The tables of the first section.
fn tables(translation: &Translation) -> Vec<&ir::Table> {
    translation.document().sections()[0]
        .blocks()
        .iter()
        .filter_map(|block| match block {
            ir::Block::Table(table) => Some(table),
            _ => None,
        })
        .collect()
}

#[test]
fn translates_tables_with_their_rows_and_cells() {
    let table = r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/><w:tblpPr w:tblpX="100"/><w:bidiVisual/><w:tblW w:w="5000" w:type="pct"/><w:jc w:val="center"/><w:tblCellSpacing w:w="40" w:type="dxa"/><w:tblInd w:w="360" w:type="dxa"/><w:tblBorders><w:top w:val="single" w:sz="8" w:color="FF0000"/><w:bottom w:val="none" w:sz="0"/><w:insideH w:val="nil"/></w:tblBorders><w:shd w:val="clear" w:fill="EEEEEE"/><w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="100" w:type="dxa"/><w:right w:w="10" w:type="pct"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="3000"/><w:gridCol w:w="1000"/></w:tblGrid>
        <w:tr><w:trPr><w:cantSplit/><w:trHeight w:val="400"/><w:tblHeader/></w:trPr>
            <w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/><w:gridSpan w:val="2"/><w:vMerge w:val="restart"/><w:tcBorders><w:top w:val="none" w:sz="0"/><w:start w:val="single" w:sz="4"/><w:bottom w:val="nil"/></w:tcBorders><w:shd w:val="clear" w:fill="00FF00"/><w:noWrap/><w:tcMar><w:top w:w="50" w:type="dxa"/><w:bottom w:w="0" w:type="auto"/></w:tcMar><w:textDirection w:val="btLr"/><w:vAlign w:val="center"/><w:hideMark/></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc>
            <w:tc><w:tcPr><w:tcW w:w="0" w:type="dxa"/></w:tcPr><w:p/></w:tc></w:tr>
        <w:tr><w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="2"/><w:wBefore w:w="1000" w:type="dxa"/><w:wAfter w:w="20" w:type="pct"/><w:trHeight w:val="300" w:hRule="exact"/></w:trPr><w:tblPrEx><w:shd w:val="clear" w:fill="FF00FF"/></w:tblPrEx>
            <w:tc><w:tcPr><w:hMerge w:val="restart"/><w:vMerge/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr>
        <w:tr><w:tc><w:tbl><w:tr><w:tc><w:p><w:r><w:t>inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:tc><w:tc/></w:tr>
        <w:tr/></w:tbl>"#;
    let document = open(&format!("{table}<w:p/>"));
    let translation = translate(&document);
    let tables = tables(&translation);
    assert_eq!(tables.len(), 1);
    let table = tables[0];
    let rgb =
        |red, green, blue| ir::ColorValue::Rgb(officewright_core::Color::rgb(red, green, blue));
    let props = table.props();
    assert_eq!(props.width(), ir::PreferredWidth::Percent(100.0));
    assert_eq!(props.layout(), ir::TableLayout::Fixed);
    assert_eq!(props.indent(), Pt(18.0));
    assert_eq!(props.alignment(), ir::TableAlignment::Center);
    assert_eq!(props.cell_spacing(), Pt(2.0));
    assert!(props.position().is_some() && props.bidi_visual());
    // A margin in percent is 0 (MS-OI29500 2.1.146 a; from Copilot's review of #159).
    assert_eq!(
        props.cell_margins(),
        ir::CellMargins::default()
            .with_start(Pt(5.0))
            .with_end(Pt(0.0))
    );
    let borders = props.borders();
    assert_eq!(
        borders.top(),
        ir::BorderSide::Line(
            ir::Border::default()
                .with_width(Pt(1.0))
                .with_color(rgb(255, 0, 0))
        )
    );
    // At the table, a border of style none is none; nil is nil; none written inherits.
    assert_eq!(borders.bottom(), ir::BorderSide::None);
    assert_eq!(borders.inside_horizontal(), ir::BorderSide::Nil);
    assert_eq!(borders.start(), ir::BorderSide::Inherit);
    assert_eq!(
        props.shading(),
        Some(ir::Shading::default().with_fill(rgb(0xEE, 0xEE, 0xEE)))
    );
    assert_eq!(table.grid(), [Pt(100.0), Pt(150.0), Pt(50.0)]);
    // The row without cells is left out.
    let rows = table.rows();
    assert_eq!(rows.len(), 3);

    let first = &rows[0];
    assert_eq!(first.height(), ir::RowHeight::AtLeast(Pt(20.0)));
    assert!(first.cant_split() && first.header());
    let cell = &first.cells()[0];
    assert_eq!(cell.width(), ir::PreferredWidth::Points(Pt(100.0)));
    assert_eq!(cell.grid_span(), 2);
    assert_eq!(cell.vertical_merge(), ir::VerticalMerge::Restart);
    // The cell's top margin, the others from the table.
    assert_eq!(
        cell.margins(),
        Some(
            ir::CellMargins::default()
                .with_top(Pt(2.5))
                .with_start(Pt(5.0))
                .with_end(Pt(0.0))
                .with_bottom(Pt(0.0))
        )
    );
    // In a cell, none is looked up in the table (MS-OI29500 2.1.169 a).
    let cell_borders = cell.borders();
    assert_eq!(cell_borders.top(), ir::BorderSide::Inherit);
    assert_eq!(cell_borders.bottom(), ir::BorderSide::Nil);
    assert!(matches!(cell_borders.start(), ir::BorderSide::Line(_)));
    assert_eq!(cell_borders.end(), ir::BorderSide::Inherit);
    assert_eq!(
        cell.shading(),
        Some(ir::Shading::default().with_fill(rgb(0, 255, 0)))
    );
    assert_eq!(cell.vertical_align(), ir::CellVerticalAlign::Center);
    assert!(cell.no_wrap() && cell.hide_mark());
    assert_eq!(
        cell.text_direction(),
        ir::TextDirection::BottomToTopLeftToRight
    );
    // A width of 0 is automatic.
    assert_eq!(first.cells()[1].width(), ir::PreferredWidth::Auto);

    let second = &rows[1];
    assert_eq!(second.height(), ir::RowHeight::Exact(Pt(15.0)));
    assert_eq!(
        (second.grid_before(), second.width_before()),
        (1, ir::PreferredWidth::Points(Pt(50.0)))
    );
    assert_eq!(
        (second.grid_after(), second.width_after()),
        (2, ir::PreferredWidth::Percent(0.4))
    );
    // The cell that continues a horizontal merge widens the one it continues.
    assert_eq!(second.cells().len(), 1);
    assert_eq!(second.cells()[0].grid_span(), 2);
    assert_eq!(
        second.cells()[0].vertical_merge(),
        ir::VerticalMerge::Continue
    );

    // A cell that ends with a table, and an empty cell, end with an empty paragraph.
    let third = &rows[2];
    let blocks = third.cells()[0].blocks();
    assert!(matches!(blocks[0], ir::Block::Table(_)));
    assert!(matches!(blocks[1], ir::Block::Paragraph(_)));
    assert_eq!(blocks.len(), 2);
    assert!(matches!(
        third.cells()[1].blocks(),
        [ir::Block::Paragraph(_)]
    ));

    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        [
            "sections[0].blocks[0].rows[1]: the row's table property exceptions (shading) are not applied; the table's are used",
            "sections[0].blocks[0].rows[2].cells[0]: a cell that does not end with a paragraph gets an empty one",
            "sections[0].blocks[0].rows[2].cells[1]: a cell that does not end with a paragraph gets an empty one",
            "sections[0].blocks[0].rows[3]: a row without cells is left out",
        ]
    );
}

#[test]
fn leaves_out_tables_without_rows_and_tables_nested_too_deep() {
    let depth = ir::MAX_TABLE_DEPTH + 5;
    let nested = format!(
        "{}<w:p/>{}",
        "<w:tbl><w:tr><w:tc>".repeat(depth),
        "</w:tc></w:tr></w:tbl>".repeat(depth)
    );
    let body = format!("<w:tbl><w:tblGrid/></w:tbl>{nested}<w:p/>");
    let options = LoadOptions::new().with_limits(Limits::new().with_max_xml_depth(1 << 12));
    let document = options.open_bytes(docx(&body)).unwrap();
    let translation = translate(&document);
    let messages: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    // Each kept table's cell ends with the table in it, so gets an empty paragraph.
    let added = "a cell that does not end with a paragraph gets an empty one";
    let mut expected = vec![
        "a table without rows is left out",
        "a table nested more than 100 deep is left out",
    ];
    expected.extend([added; ir::MAX_TABLE_DEPTH]);
    assert_eq!(messages, expected);
    // The tables down to the limit are kept, each cell ending with a paragraph.
    let mut kept = 0;
    let mut blocks = translation.document().sections()[0].blocks();
    while let Some(ir::Block::Table(table)) = blocks.first() {
        kept += 1;
        blocks = table.rows()[0].cells()[0].blocks();
    }
    assert_eq!(kept, ir::MAX_TABLE_DEPTH);
}

#[test]
fn translates_tables_nested_to_the_limit_on_a_small_stack() {
    // The translation recurses once per nested table. With full debug info, as CI builds
    // tests, this takes about 0.85 MiB: some 66 KiB, and 8 KiB a level for the IR's limit
    // of 100 levels; less in release. Before the frames on that path were made small
    // (#187), it took about 2 MiB. The thread's stack of 1.5 MiB leaves room for other
    // platforms and compilers; this test fails if a level nearly doubles, to about
    // 15 KiB.
    let depth = ir::MAX_TABLE_DEPTH;
    let body = format!(
        "{}<w:p/>{}",
        "<w:tbl><w:tr><w:tc>".repeat(depth),
        "</w:tc></w:tr></w:tbl><w:p/>".repeat(depth)
    );
    let options = LoadOptions::new().with_limits(Limits::new().with_max_xml_depth(1 << 12));
    let document = options.open_bytes(docx(&body)).unwrap();
    let kept = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("100 nested tables on 1.5 MiB of stack".into())
            .stack_size(1_536 * 1024)
            .spawn_scoped(scope, || {
                let translation = document.to_layout_ir();
                let mut kept = 0;
                let mut blocks = translation.document().sections()[0].blocks();
                while let Some(ir::Block::Table(table)) = blocks.first() {
                    kept += 1;
                    blocks = table.rows()[0].cells()[0].blocks();
                }
                kept
            })
            .unwrap()
            .join()
            .unwrap()
    });
    assert_eq!(kept, depth);
}

#[test]
fn translates_the_rest_of_table_properties() {
    let table = r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="pct"/><w:jc w:val="right"/><w:tblBorders><w:end w:val="single" w:sz="4"/><w:insideV w:val="dotted" w:sz="4"/></w:tblBorders><w:tblCellMar><w:top w:w="-100" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="-100"/><w:gridCol w:w="1000"/></w:tblGrid>
        <w:tr><w:trPr><w:gridBefore w:val="-1"/><w:trHeight w:val="400" w:hRule="auto"/></w:trPr>
            <w:tc><w:tcPr><w:gridSpan w:val="0"/><w:vAlign w:val="bottom"/><w:textDirection w:val="tbRl"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#;
    let translation = translate(&open(&format!("{table}<w:p/>")));
    let table = tables(&translation)[0];
    let props = table.props();
    // A width of 0 percent is automatic (MS-OI29500 §17.4.63(a)).
    assert_eq!(props.width(), ir::PreferredWidth::Auto);
    assert_eq!(props.alignment(), ir::TableAlignment::End);
    let line =
        |style| ir::BorderSide::Line(ir::Border::default().with_style(style).with_width(Pt(0.5)));
    assert_eq!(props.borders().end(), line(ir::BorderStyle::Single));
    assert_eq!(
        props.borders().inside_vertical(),
        line(ir::BorderStyle::Dotted)
    );
    // Negative lengths and counts are 0; a span of 0 is 1.
    assert_eq!(props.cell_margins().top(), Pt(0.0));
    assert_eq!(table.grid(), [Pt(0.0), Pt(50.0)]);
    let row = &table.rows()[0];
    assert_eq!(row.grid_before(), 0);
    // The rule auto ignores the height.
    assert_eq!(row.height(), ir::RowHeight::Auto);
    let cell = &row.cells()[0];
    assert_eq!(cell.grid_span(), 1);
    assert_eq!(cell.vertical_align(), ir::CellVerticalAlign::Bottom);
    assert_eq!(
        cell.text_direction(),
        ir::TextDirection::TopToBottomRightToLeft
    );
}

#[test]
fn translates_widths_beyond_range_and_negative_spacing_into_valid_ir() {
    // Values the IR rejects: the reader reads a width beyond 32 bits of its unit as not
    // written (#115), and a negative cell spacing is 0. `translate` validates the IR.
    let long = "1".repeat(400);
    let table_properties = [
        format!(r#"<w:tblW w:w="{long}" w:type="dxa"/>"#),
        format!(r#"<w:tblW w:w="{long}" w:type="pct"/>"#),
        format!(r#"<w:tblW w:w="{long}%"/>"#),
        format!(r#"<w:tblInd w:w="{long}" w:type="dxa"/>"#),
        format!(r#"<w:tblCellSpacing w:w="{long}" w:type="dxa"/>"#),
        format!(r#"<w:tblCellMar><w:top w:w="{long}" w:type="dxa"/></w:tblCellMar>"#),
        r#"<w:tblCellSpacing w:w="-40" w:type="dxa"/>"#.to_owned(),
    ];
    for written in &table_properties {
        let body = format!(
            "<w:tbl><w:tblPr>{written}</w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"
        );
        let translation = translate(&open(&body));
        assert_eq!(tables(&translation)[0].props().cell_spacing(), Pt(0.0));
    }
    let rows = [
        format!(r#"<w:trPr><w:wBefore w:w="{long}" w:type="dxa"/></w:trPr><w:tc><w:p/></w:tc>"#),
        format!(r#"<w:trPr><w:wAfter w:w="{long}" w:type="dxa"/></w:trPr><w:tc><w:p/></w:tc>"#),
        format!(r#"<w:tc><w:tcPr><w:tcW w:w="{long}" w:type="dxa"/></w:tcPr><w:p/></w:tc>"#),
        format!(r#"<w:tc><w:tcPr><w:tcW w:w="{long}" w:type="pct"/></w:tcPr><w:p/></w:tc>"#),
        format!(
            r#"<w:tc><w:tcPr><w:tcMar><w:start w:w="{long}" w:type="dxa"/></w:tcMar></w:tcPr><w:p/></w:tc>"#
        ),
    ];
    for row in &rows {
        translate(&open(&format!("<w:tbl><w:tr>{row}</w:tr></w:tbl><w:p/>")));
    }
}

#[test]
fn folds_long_horizontal_merges_moving_the_widened_cell() {
    // A cell of many paragraphs, widened by as many continuing cells. The widened cell
    // is moved, not copied once per continuing cell, which took half a minute at 30,000:
    // its blocks stay where they were built.
    let n = 10_000;
    let body = format!(
        r#"<w:tbl><w:tr><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr>{}</w:tc>{}</w:tr></w:tbl><w:p/>"#,
        "<w:p/>".repeat(n),
        "<w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc>".repeat(n)
    );
    let document = open(&body);
    let (translation, copies) = work_of(|work| work.cell_copies, || translate(&document));
    assert_eq!(copies, 0);
    let cells = tables(&translation)[0].rows()[0].cells();
    assert_eq!(cells.len(), 1);
    assert_eq!(usize::from(cells[0].grid_span()), n + 1);
    assert_eq!(cells[0].blocks().len(), n);
    assert!(translation.left_out().is_empty());
}

#[test]
fn translates_cell_values_word_reads_its_own_way() {
    let body = r#"<w:tbl><w:tblPr><w:tblBorders><w:start w:val="double" w:sz="4"/></w:tblBorders><w:tblCellMar><w:top w:w="100" w:type="dxa"/><w:start w:w="200" w:type="dxa"/><w:end w:type="nil"/></w:tblCellMar></w:tblPr>
        <w:tr>
            <w:tc><w:tcPr><w:tcMar><w:top w:w="0" w:type="nil"/><w:start w:type="nil"/><w:bottom w:w="40" w:type="dxa"/></w:tcMar><w:vAlign w:val="both"/><w:textDirection w:val="lrTbV"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:textDirection w:val="tbRlV"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:textDirection w:val="tbLrV"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:gridSpan w:val="2"/><w:hMerge/></w:tcPr><w:p/></w:tc>
        </w:tr></w:tbl><w:p/>"#;
    let translation = translate(&open(body));
    let table = tables(&translation)[0];
    let props = table.props();
    assert_eq!(
        props.borders().start(),
        ir::BorderSide::Line(
            ir::Border::default()
                .with_style(ir::BorderStyle::Double)
                .with_width(Pt(0.5))
        )
    );
    // A table's nil margin is 0, as Word's render of E-table-cell-margins-nil shows.
    let margins = props.cell_margins();
    assert_eq!(
        (
            margins.top(),
            margins.start(),
            margins.bottom(),
            margins.end()
        ),
        (Pt(5.0), Pt(10.0), Pt(0.0), Pt(0.0))
    );
    let cells = table.rows()[0].cells();
    // Word ignores a cell's nil margin, which then comes from the table (MS-OI29500
    // §17.4.77(a) and the notes on the other sides).
    let margins = cells[0].margins().unwrap();
    assert_eq!(
        (
            margins.top(),
            margins.start(),
            margins.bottom(),
            margins.end()
        ),
        (Pt(5.0), Pt(10.0), Pt(2.0), Pt(0.0))
    );
    // Both is top in a cell (MS-OI29500 §17.4.83(a)); so is none.
    assert_eq!(cells[0].vertical_align(), ir::CellVerticalAlign::Top);
    assert_eq!(cells[1].vertical_align(), ir::CellVerticalAlign::Top);
    let directions: Vec<_> = cells[..3].iter().map(ir::Cell::text_direction).collect();
    assert_eq!(
        directions,
        [
            ir::TextDirection::LeftToRightTopToBottomRotated,
            ir::TextDirection::TopToBottomRightToLeftRotated,
            ir::TextDirection::TopToBottomLeftToRightRotated,
        ]
    );
    // A continuing cell adds its own span to the cell it continues.
    assert_eq!(cells.len(), 4);
    assert_eq!(cells[3].grid_span(), 3);
}

#[test]
fn takes_cell_margins_that_are_no_length_as_word_s_renders_show() {
    // word-rules/E-table-cell-margins: Word starts the text of cells whose own margins
    // are of type pct, auto and nil where it starts that of a cell without margins of
    // its own, at the table's 5 pt.
    let margins = |kind: &str, width: u32| {
        ["top", "start", "bottom", "end"]
            .map(|side| format!(r#"<w:{side} w:w="{width}" w:type="{kind}"/>"#))
            .concat()
    };
    let cells = [("pct", 500), ("auto", 200), ("nil", 0)]
        .map(|(kind, width)| {
            format!(
                "<w:tc><w:tcPr><w:tcMar>{}</w:tcMar></w:tcPr><w:p/></w:tc>",
                margins(kind, width)
            )
        })
        .concat();
    let body = format!(
        "<w:tbl><w:tblPr><w:tblCellMar>{}</w:tblCellMar></w:tblPr><w:tr>{cells}<w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>",
        margins("dxa", 100)
    );
    let translation = translate(&open(&body));
    let table = tables(&translation)[0];
    let five = ir::CellMargins::default()
        .with_top(Pt(5.0))
        .with_start(Pt(5.0))
        .with_bottom(Pt(5.0))
        .with_end(Pt(5.0));
    assert_eq!(table.props().cell_margins(), five);
    let cells = table.rows()[0].cells();
    for cell in &cells[..3] {
        assert_eq!(cell.margins(), Some(five));
    }
    assert_eq!(cells[3].margins(), None);
    // With another table margin on each side, each side of such a cell takes the table's
    // margin on that side.
    let table_margins = r#"<w:top w:w="20" w:type="dxa"/><w:start w:w="40" w:type="dxa"/><w:bottom w:w="60" w:type="dxa"/><w:end w:w="80" w:type="dxa"/>"#;
    let table_of_sides = ir::CellMargins::default()
        .with_top(Pt(1.0))
        .with_start(Pt(2.0))
        .with_bottom(Pt(3.0))
        .with_end(Pt(4.0));
    for (kind, width) in [("pct", 500), ("auto", 200), ("nil", 0)] {
        let body = format!(
            "<w:tbl><w:tblPr><w:tblCellMar>{table_margins}</w:tblCellMar></w:tblPr><w:tr><w:tc><w:tcPr><w:tcMar>{}</w:tcMar></w:tcPr><w:p/></w:tc></w:tr></w:tbl><w:p/>",
            margins(kind, width)
        );
        let translation = translate(&open(&body));
        let cell = &tables(&translation)[0].rows()[0].cells()[0];
        assert_eq!(cell.margins(), Some(table_of_sides), "{kind}");
    }

    // word-rules/E-table-cell-margins-nil: in a table style whose margins are 10 pt, a
    // table's own side of type nil is 0 at the start and the end (and at the top and
    // bottom, where Word's render agrees with 0); the other sides keep the style's.
    let styles = format!(
        r#"<w:style w:type="table" w:styleId="Margins10"><w:name w:val="Margins10"/><w:tblPr><w:tblCellMar>{}</w:tblCellMar></w:tblPr></w:style>"#,
        margins("dxa", 200)
    );
    for side in ["top", "start", "bottom", "end"] {
        let body = format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="Margins10"/><w:tblCellMar><w:{side} w:w="0" w:type="nil"/></w:tblCellMar></w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"#
        );
        let document = with_parts(
            &body,
            &[(
                "styles",
                "styles.xml",
                format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#),
            )],
        );
        let translation = translate(&document);
        let margins = tables(&translation)[0].props().cell_margins();
        let width = |of: &str| if of == side { Pt(0.0) } else { Pt(10.0) };
        let expected = ir::CellMargins::default()
            .with_top(width("top"))
            .with_start(width("start"))
            .with_bottom(width("bottom"))
            .with_end(width("end"));
        assert_eq!(margins, expected, "{side}");
    }

    // word-rules/E-table-cell-margins-style (#596): the table's margins 5 pt, its style's
    // 15 pt in the whole table's w:tcPr or in the first column's. A cell's own top margin
    // of type nil, pct or auto takes the style's 15 pt, as Word draws it; its start and
    // end the table's 5 pt; its bottom, which the render cannot show, as its top.
    let style_cells = |styles: &str, style: &str, cells: &str| {
        let body = format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="{style}"/><w:tblLook w:firstRow="0" w:lastRow="0" w:firstColumn="1" w:lastColumn="0" w:noHBand="0" w:noVBand="0"/><w:tblCellMar>{}</w:tblCellMar></w:tblPr><w:tr>{cells}</w:tr></w:tbl><w:p/>"#,
            margins("dxa", 100)
        );
        let document = with_parts(
            &body,
            &[(
                "styles",
                "styles.xml",
                format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#),
            )],
        );
        let translation = translate(&document);
        tables(&translation)[0].rows()[0]
            .cells()
            .iter()
            .map(ir::Cell::margins)
            .collect::<Vec<_>>()
    };
    let own = |kind: &str, width: u32| {
        format!(
            "<w:tc><w:tcPr><w:tcMar>{}</w:tcMar></w:tcPr><w:p/></w:tc>",
            margins(kind, width)
        )
    };
    let whole = format!(
        r#"<w:style w:type="table" w:styleId="Margins15"><w:name w:val="Margins15"/><w:tcPr><w:tcMar>{}</w:tcMar></w:tcPr></w:style>"#,
        margins("dxa", 300)
    );
    let fifteen = ir::CellMargins::default()
        .with_top(Pt(15.0))
        .with_start(Pt(15.0))
        .with_bottom(Pt(15.0))
        .with_end(Pt(15.0));
    let above_and_below = ir::CellMargins::default()
        .with_top(Pt(15.0))
        .with_start(Pt(5.0))
        .with_bottom(Pt(15.0))
        .with_end(Pt(5.0));
    let cells = [("nil", 0), ("pct", 500), ("auto", 200)]
        .map(|(kind, width)| own(kind, width))
        .concat()
        + "<w:tc><w:p/></w:tc>";
    assert_eq!(
        style_cells(&whole, "Margins15", &cells),
        [
            Some(above_and_below),
            Some(above_and_below),
            Some(above_and_below),
            Some(fifteen)
        ]
    );
    // Case 05: the first column's margins reach the whole row (MS-OI29500 §17.7.6.8(a)).
    let first_column = format!(
        r#"<w:style w:type="table" w:styleId="FirstCol15"><w:name w:val="FirstCol15"/><w:tblStylePr w:type="firstCol"><w:tcPr><w:tcMar>{}</w:tcMar></w:tcPr></w:tblStylePr></w:style>"#,
        margins("dxa", 300)
    );
    assert_eq!(
        style_cells(
            &first_column,
            "FirstCol15",
            &(own("nil", 0) + "<w:tc><w:p/></w:tc>")
        ),
        [Some(above_and_below), Some(fifteen)]
    );
    // A side the style gives no margin on, or no length, takes the table's.
    let start_only = r#"<w:style w:type="table" w:styleId="Start15"><w:name w:val="Start15"/><w:tcPr><w:tcMar><w:start w:w="300" w:type="dxa"/><w:top w:w="0" w:type="nil"/></w:tcMar></w:tcPr></w:style>"#;
    assert_eq!(
        style_cells(start_only, "Start15", &own("nil", 0)),
        [Some(five)]
    );
    // A length of the cell's own stays.
    assert_eq!(
        style_cells(&whole, "Margins15", &own("dxa", 40)),
        [Some(
            ir::CellMargins::default()
                .with_top(Pt(2.0))
                .with_start(Pt(2.0))
                .with_bottom(Pt(2.0))
                .with_end(Pt(2.0))
        )]
    );
}

#[test]
fn floats_tables_as_word_does() {
    let floats = |position: &str| {
        let body = format!(
            "<w:tbl><w:tblPr>{position}</w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"
        );
        tables(&translate(&open(&body)))[0]
            .props()
            .position()
            .is_some()
    };
    // Word ignores a w:tblpPr without attributes, and one at 0, 0 from the text
    // horizontally and from anything but the text vertically, with the anchors Word
    // takes when none is written (MS-OI29500 §17.4.57(b), (c)).
    for ignored in [
        "",
        "<w:tblpPr/>",
        r#"<w:tblpPr w:tblpX="0" w:tblpY="0"/>"#,
        r#"<w:tblpPr w:horzAnchor="text" w:vertAnchor="margin" w:tblpX="0" w:tblpY="0"/>"#,
        r#"<w:tblpPr w:horzAnchor="text" w:vertAnchor="page"/>"#,
        r#"<w:tblpPr w:leftFromText="180"/>"#,
    ] {
        assert!(!floats(ignored), "{ignored}");
    }
    for kept in [
        r#"<w:tblpPr w:vertAnchor="text" w:tblpX="0" w:tblpY="0"/>"#,
        r#"<w:tblpPr w:horzAnchor="margin"/>"#,
        // Word writes 1 twip for a distance of 0, so that its table is not ignored.
        r#"<w:tblpPr w:tblpX="1" w:tblpY="0"/>"#,
        r#"<w:tblpPr w:tblpX="0" w:tblpY="1"/>"#,
        r#"<w:tblpPr w:tblpY="-720"/>"#,
        // A position given as an alignment is no distance of 0 (n779642.docx).
        r#"<w:tblpPr w:tblpYSpec="bottom"/>"#,
        r#"<w:tblpPr w:horzAnchor="text" w:vertAnchor="page" w:tblpXSpec="center"/>"#,
    ] {
        assert!(floats(kept), "{kept}");
    }
}

#[test]
fn translates_where_a_table_floats() {
    use ir::{AnchorHorizontalAlign as Across, AnchorVerticalAlign as Down};
    use ir::{HorizontalPlacement, HorizontalReference, VerticalPlacement, VerticalReference};

    let position = |attributes: &str, more: &str| {
        let body = format!(
            "<w:tbl><w:tblPr><w:tblpPr {attributes}/>{more}</w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"
        );
        *tables(&translate(&open(&body)))[0]
            .props()
            .position()
            .expect("a floating table")
    };
    let place = |attributes: &str| {
        let position = position(attributes, "");
        let (across, down) = (position.horizontal(), position.vertical());
        (
            (across.relative_to(), across.placement()),
            (down.relative_to(), down.placement()),
        )
    };
    let across = |points| HorizontalPlacement::Offset(Pt(points));
    let down = |points| VerticalPlacement::Offset(Pt(points));
    // The header of business/contract-hhs-sow-usability-testing.docx; 1 twip is 0
    // (MS-OI29500 §17.4.57(e)).
    assert_eq!(
        place(r#"w:vertAnchor="page" w:horzAnchor="page" w:tblpX="85" w:tblpY="1""#),
        (
            (HorizontalReference::Page, across(4.2)),
            (VerticalReference::Page, down(0.0))
        )
    );
    assert_eq!(
        place(r#"w:vertAnchor="text" w:horzAnchor="margin" w:tblpX="1" w:tblpY="475""#),
        (
            (HorizontalReference::Margin, across(0.0)),
            (VerticalReference::Paragraph, down(23.75))
        )
    );
    // Without anchors: from the text across and from the margin down (§17.4.57(c)).
    assert_eq!(
        place(r#"w:tblpX="-40" w:tblpY="2""#),
        (
            (HorizontalReference::Column, across(-2.05)),
            (VerticalReference::Margin, down(0.05))
        )
    );
    // One twip before what is written, across and down from the page or the margins; down
    // from the text the value counts whole.
    assert_eq!(
        place(r#"w:vertAnchor="margin" w:horzAnchor="margin" w:tblpX="-12" w:tblpY="-4""#),
        (
            (HorizontalReference::Margin, across(-0.65)),
            (VerticalReference::Margin, down(-0.25))
        )
    );
    assert_eq!(
        place(r#"w:vertAnchor="text" w:tblpY="-4""#).1,
        (VerticalReference::Paragraph, down(-0.2))
    );
    for (written, align) in [("-4", Across::Center), ("-8", Across::Right)] {
        let ((_, placement), _) = place(&format!(r#"w:tblpX="{written}""#));
        assert_eq!(placement, HorizontalPlacement::Align(align), "{written}");
    }
    // An alignment wins over a distance, but not down from the text, where there is none.
    for (name, across, down) in [
        ("center", Across::Center, Down::Center),
        ("inside", Across::Inside, Down::Inside),
        ("outside", Across::Outside, Down::Outside),
    ] {
        assert_eq!(
            place(&format!(
                r#"w:tblpX="40" w:tblpY="40" w:tblpXSpec="{name}" w:tblpYSpec="{name}""#
            )),
            (
                (
                    HorizontalReference::Column,
                    HorizontalPlacement::Align(across)
                ),
                (VerticalReference::Margin, VerticalPlacement::Align(down))
            ),
            "{name}"
        );
    }
    for (name, align) in [("left", Across::Left), ("right", Across::Right)] {
        let ((_, placement), _) = place(&format!(r#"w:tblpXSpec="{name}""#));
        assert_eq!(placement, HorizontalPlacement::Align(align), "{name}");
    }
    for (name, align) in [("top", Down::Top), ("bottom", Down::Bottom)] {
        let (_, (_, placement)) = place(&format!(r#"w:tblpYSpec="{name}""#));
        assert_eq!(placement, VerticalPlacement::Align(align), "{name}");
    }
    assert_eq!(
        place(r#"w:vertAnchor="text" w:tblpY="40" w:tblpYSpec="bottom""#).1,
        (VerticalReference::Paragraph, down(2.0))
    );
    assert_eq!(
        place(r#"w:vertAnchor="page" w:tblpY="40" w:tblpYSpec="inline""#).1,
        (VerticalReference::Paragraph, down(0.0))
    );

    // The distances from the text, and whether it may overlap others.
    let position = |attributes: &str, more: &str| {
        let position = position(attributes, more);
        let around = position.distances();
        (
            [around.left(), around.top(), around.right(), around.bottom()].map(|side| side.0),
            position.allow_overlap(),
        )
    };
    assert_eq!(
        position(
            r#"w:leftFromText="180" w:rightFromText="20" w:topFromText="40" w:bottomFromText="60" w:tblpY="1""#,
            r#"<w:tblOverlap w:val="never"/>"#
        ),
        ([9.0, 2.0, 1.0, 3.0], false)
    );
    assert_eq!(position(r#"w:tblpY="1""#, ""), ([0.0; 4], true));
    assert_eq!(
        position(
            r#"w:leftFromText="-20" w:tblpY="1""#,
            r#"<w:tblOverlap w:val="overlap"/>"#
        ),
        ([0.0; 4], true)
    );
}

#[test]
fn translates_the_spacing_between_cells_in_twips_alone() {
    // Word takes a spacing in percent, or of type `auto` or `nil`, for none (MS-OI29500 2.1.152
    // to 2.1.154), and so a row that has such a one under a table with none is like it.
    let spacing = |written: &str| {
        let body = format!(
            r#"<w:tbl><w:tblPr>{written}</w:tblPr><w:tr><w:trPr>{written}</w:trPr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"#
        );
        let translation = translate(&open(&body));
        assert!(translation.left_out().is_empty(), "{written}");
        tables(&translation)[0].props().cell_spacing()
    };
    for (value, kind, expected) in [
        ("15", "dxa", 0.75),
        ("100", "dxa", 5.0),
        ("0", "dxa", 0.0),
        ("-15", "dxa", 0.0),
        ("50", "pct", 0.0),
        ("15", "auto", 0.0),
        ("15", "nil", 0.0),
    ] {
        let written = format!(r#"<w:tblCellSpacing w:w="{value}" w:type="{kind}"/>"#);
        assert_eq!(spacing(&written), Pt(expected), "{written}");
    }
    assert_eq!(spacing(""), Pt(0.0));
}

#[test]
fn lists_row_and_cell_properties_the_ir_has_no_place_for() {
    let body = r#"<w:tbl><w:tblPr><w:jc w:val="center"/><w:tblCellSpacing w:w="20" w:type="dxa"/></w:tblPr>
        <w:tr><w:trPr><w:jc w:val="center"/><w:tblCellSpacing w:w="20" w:type="dxa"/><w:hidden w:val="0"/></w:trPr><w:tc><w:p/></w:tc></w:tr>
        <w:tr><w:trPr><w:jc w:val="right"/><w:tblCellSpacing w:w="40" w:type="dxa"/><w:hidden/></w:trPr>
            <w:tc><w:tcPr><w:tcBorders><w:tl2br w:val="single" w:sz="4"/></w:tcBorders><w:tcFitText/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:tcBorders><w:tl2br w:val="none"/><w:tr2bl w:val="nil"/></w:tcBorders><w:tcFitText w:val="0"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc>
            <w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p><w:r><w:t>second</w:t></w:r></w:p></w:tc>
            <w:tc><w:tcPr><w:tcBorders><w:tr2bl w:val="single" w:sz="4"/></w:tcBorders></w:tcPr><w:p/></w:tc>
        </w:tr></w:tbl><w:p/>"#;
    let translation = translate(&open(body));
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    // A row that repeats the table's alignment and spacing, as Word writes every row, is
    // not listed; neither is a continuing cell that is empty.
    assert_eq!(
        left_out,
        [
            "sections[0].blocks[0].rows[1]: the row's own alignment is not applied; the table's is used",
            "sections[0].blocks[0].rows[1]: the row's own cell spacing is not applied; the table's is used",
            "sections[0].blocks[0].rows[1]: the row's hidden end mark (w:hidden) is not applied",
            "sections[0].blocks[0].rows[1].cells[0]: the cell's text fitting (w:tcFitText) is not applied",
            "sections[0].blocks[0].rows[1].cells[0]: the cell's diagonal borders are not drawn",
            "sections[0].blocks[0].rows[1].cells[2]: the content of a cell that continues a horizontal merge is left out",
            "sections[0].blocks[0].rows[1].cells[3]: the cell's diagonal borders are not drawn",
        ]
    );
    // The merged cell keeps its own content only.
    let cells = tables(&translation)[0].rows()[1].cells();
    assert_eq!(cells.len(), 4);
    assert_eq!(cells[2].grid_span(), 3);
    assert!(matches!(cells[2].blocks(), [ir::Block::Paragraph(p)] if p.inlines().is_empty()));
}

#[test]
fn gives_the_paragraph_added_to_a_cell_the_default_paragraph_style_s_mark() {
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:rPr><w:sz w:val="40"/></w:rPr></w:style></w:styles>"#
    );
    let document = with_parts(
        "<w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl><w:p/>",
        &[("styles", "styles.xml", styles)],
    );
    let translation = translate(&document);
    let blocks = tables(&translation)[0].rows()[0].cells()[0].blocks();
    let [ir::Block::Table(_), ir::Block::Paragraph(added)] = blocks else {
        panic!("no paragraph added after the nested table");
    };
    let ir = translation.document();
    assert_eq!(ir.run_style(added.mark()).unwrap().size(), Pt(20.0));
}

#[test]
fn translates_ligatures_and_contextual_alternates() {
    let body = r#"<w:p><w:r><w:rPr><w14:ligatures w14:val="standardHistorical"/><w14:cntxtAlts/></w:rPr><w:t>x</w:t></w:r><w:r><w:t>y</w:t></w:r></w:p>"#;
    let translation = translate(&open_type(body));
    let ir = translation.document();
    let inlines = paragraphs(&translation)[0].inlines();
    let set = ir.run_style(style_of(&inlines[0])).unwrap();
    assert_eq!(
        set.ligatures(),
        ir::Ligatures::default()
            .with_standard(true)
            .with_historical(true)
    );
    assert!(set.contextual_alternates());
    // Without a styles part, Word's defaults: standard and contextual ligatures.
    let defaults = ir.run_style(style_of(&inlines[1])).unwrap();
    assert_eq!(
        defaults.ligatures(),
        ir::Ligatures::default()
            .with_standard(true)
            .with_contextual(true)
    );
    assert!(!defaults.contextual_alternates());
    // Without enableOpenTypeFeatures, Word uses neither ([MS-DOCX] 2.3.3), and the two
    // runs share a run style. The mark asks for both too, so that the style built first,
    // the mark's, is built from a format that asks for them.
    let marked = body.replace(
        "<w:p>",
        r#"<w:p><w:pPr><w:rPr><w14:ligatures w14:val="all"/><w14:cntxtAlts/></w:rPr></w:pPr>"#,
    );
    let translation = translate(&open(&marked));
    let paragraph = paragraphs(&translation)[0];
    let inlines = paragraph.inlines();
    let ir = translation.document();
    for id in [paragraph.mark(), style_of(&inlines[0])] {
        let style = ir.run_style(id).unwrap();
        assert_eq!(style.ligatures(), ir::Ligatures::default());
        assert!(!style.contextual_alternates());
    }
    assert_eq!(style_of(&inlines[0]), style_of(&inlines[1]));
    // The setting on as any on/off value writes on.
    for on in ["true", "on", " 1 "] {
        let settings = format!(
            r#"<w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="{on}"/>"#
        );
        let translation = translate(&with_compat(body, &settings));
        let inlines = paragraphs(&translation)[0].inlines();
        let style = translation
            .document()
            .run_style(style_of(&inlines[0]))
            .unwrap();
        assert!(style.contextual_alternates(), "{on}");
    }
    // The setting off, or turned off by a later one, is the same.
    for settings in [
        r#"<w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="0"/>"#,
        r#"<w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/><w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="0"/>"#,
    ] {
        let translation = translate(&with_compat(body, settings));
        let inlines = paragraphs(&translation)[0].inlines();
        let style = translation
            .document()
            .run_style(style_of(&inlines[0]))
            .unwrap();
        assert_eq!(style.ligatures(), ir::Ligatures::default(), "{settings}");
    }
}

/// A document whose settings hold `compat_settings` among its compatibility settings.
fn with_compat(body: &str, compat_settings: &str) -> Document {
    let settings =
        format!(r#"<w:settings xmlns:w="{W}"><w:compat>{compat_settings}</w:compat></w:settings>"#);
    with_parts(body, &[("settings", "settings.xml", settings)])
}

/// A document that turns OpenType features on, as Word 2010 and later do.
fn open_type(body: &str) -> Document {
    with_compat(
        body,
        r#"<w:compatSetting w:name="enableOpenTypeFeatures" w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>"#,
    )
}

/// The text of the paragraphs of some IR blocks, one line each.
fn texts(blocks: &[ir::Block]) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => Some(
                paragraph
                    .inlines()
                    .iter()
                    .filter_map(|inline| match inline {
                        ir::Inline::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn translates_headers_and_footers_in_effect() {
    let story = |root: &str, text: &str| {
        format!(r#"<w:{root} xmlns:w="{W}"><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:{root}>"#)
    };
    let body = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId0"/><w:headerReference w:type="first" r:id="rId1"/><w:footerReference w:type="default" r:id="rId2"/><w:titlePg/></w:sectPr></w:pPr></w:p><w:p/><w:sectPr><w:footerReference w:type="even" r:id="rId3"/></w:sectPr>"#;
    let document = with_parts(
        body,
        &[
            (
                "header",
                "header1.xml",
                story(
                    "hdr",
                    r#"default header</w:t></w:r><w:r><w:dayShort/></w:r><w:r><w:t>"#,
                ),
            ),
            ("header", "header2.xml", story("hdr", "first header")),
            (
                "footer",
                "footer1.xml",
                story(
                    "ftr",
                    r#"default footer</w:t></w:r><w:r><w:dayShort/></w:r><w:r><w:t>"#,
                ),
            ),
            ("footer", "footer2.xml", story("ftr", "even footer")),
        ],
    );
    let translation = translate(&document);
    // Translated once for both sections, and placed as the IR's report places it.
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        [
            "sections[0].headers.primary[0].inlines: an element in a run is left out (w:dayShort)",
            "sections[0].footers.primary[0].inlines: an element in a run is left out (w:dayShort)",
        ]
    );
    let sections = translation.document().sections();
    let (first, second) = (&sections[0], &sections[1]);
    assert_eq!(texts(first.headers().primary()), ["default header"]);
    assert_eq!(texts(first.headers().first()), ["first header"]);
    assert!(first.headers().even().is_empty());
    assert_eq!(texts(first.footers().primary()), ["default footer"]);
    // The second section inherits what it does not name.
    assert_eq!(texts(second.headers().primary()), ["default header"]);
    assert_eq!(texts(second.headers().first()), ["first header"]);
    assert_eq!(texts(second.footers().primary()), ["default footer"]);
    assert_eq!(texts(second.footers().even()), ["even footer"]);
}

#[test]
fn bounds_the_copies_of_headers_in_sections_by_their_memory() {
    // In tests the copies may take 1 MiB, or as much as the document's XML if that is
    // more. A header of one 200,000-byte text in 31 sections is two blocks and inlines,
    // but each copy takes over 200,000 bytes.
    let copies = |body_text: usize| {
        let header = format!(
            r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:hdr>"#,
            "h".repeat(200_000)
        );
        let section = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId0"/></w:sectPr></w:pPr></w:p>"#;
        let body = format!(
            "{}<w:p><w:r><w:t>{}</w:t></w:r></w:p>",
            section.repeat(30),
            "b".repeat(body_text)
        );
        let document = with_parts(&body, &[("header", "header1.xml", header)]);
        let translation = translate(&document);
        let with_header = translation
            .document()
            .sections()
            .iter()
            .filter(|section| !section.headers().primary().is_empty())
            .count();
        let left_out: Vec<String> = translation
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect();
        (with_header, left_out)
    };
    let (with_header, left_out) = copies(0);
    assert_eq!(with_header, 5);
    assert_eq!(left_out.len(), 26, "{left_out:?}");
    assert_eq!(
        left_out[0],
        "sections[5].headers.primary: a header is left out: the copies of headers and \
         footers in sections have reached their limit"
    );
    // A document of 3,000,000 bytes more XML may copy that much more.
    let (with_header, _) = copies(3_000_000);
    assert!((14..=16).contains(&with_header), "{with_header}");
}

#[test]
fn translates_notes_where_the_text_refers_to_them() {
    let notes = |root: &str, note: &str, extra: &str| {
        format!(
            r#"<w:{root} xmlns:w="{W}"><w:{note} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r><w:r><w:dayShort/></w:r></w:p></w:{note}><w:{note} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{note}>{extra}<w:{note} w:id="1"><w:p><w:r><w:{note}Ref/></w:r><w:r><w:t xml:space="preserve"> note one</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p></w:{note}><w:{note} w:id="2"><w:p><w:r><w:t>note two</w:t></w:r></w:p></w:{note}></w:{root}>"#
        )
    };
    let notice = r#"<w:footnote w:type="continuationNotice" w:id="3"><w:p><w:r><w:t>continued</w:t></w:r></w:p></w:footnote>"#;
    // The reference to the separator, which is no note, comes first: the notes are
    // still numbered from 0 in the places of what is left out.
    let body = r#"<w:p><w:r><w:footnoteReference w:id="-1"/></w:r><w:r><w:t>a</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:endnoteReference w:id="2"/></w:r></w:p>"#;
    let document = with_parts(
        body,
        &[
            (
                "footnotes",
                "footnotes.xml",
                notes("footnotes", "footnote", notice),
            ),
            ("endnotes", "endnotes.xml", notes("endnotes", "endnote", "")),
        ],
    );
    let translation = translate(&document);
    let ir = translation.document();
    let references: Vec<ir::NoteId> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .filter_map(|inline| match inline {
            ir::Inline::NoteReference { note, .. } => Some(*note),
            _ => None,
        })
        .collect();
    // Two references to footnote 1 name one IR note; the separator is no note to refer
    // to.
    assert_eq!(references.len(), 3);
    assert_eq!(references[0], references[1]);
    let footnote = ir.note(references[0]).unwrap();
    assert_eq!(footnote.kind(), ir::NoteKind::Footnote);
    assert_eq!(texts(footnote.blocks()), [" note one"]);
    let ir::Block::Paragraph(paragraph) = &footnote.blocks()[0] else {
        panic!("a paragraph");
    };
    assert!(matches!(
        paragraph.inlines()[0],
        ir::Inline::NoteNumber { .. }
    ));
    let endnote = ir.note(references[2]).unwrap();
    assert_eq!(endnote.kind(), ir::NoteKind::Endnote);
    assert_eq!(texts(endnote.blocks()), ["note two"]);
    // The separators, from the notes of those types.
    let separators = ir.note_separators(ir::NoteKind::Footnote);
    let ir::Block::Paragraph(line) = &separators.separator()[0] else {
        panic!("a paragraph");
    };
    assert!(matches!(line.inlines()[0], ir::Inline::Separator { .. }));
    let ir::Block::Paragraph(line) = &separators.continuation_separator()[0] else {
        panic!("a paragraph");
    };
    assert!(matches!(
        line.inlines()[0],
        ir::Inline::ContinuationSeparator { .. }
    ));
    assert_eq!(texts(separators.continuation_notice()), ["continued"]);
    // Endnotes have no notice: the IR's default.
    assert!(
        ir.note_separators(ir::NoteKind::Endnote)
            .continuation_notice()
            .is_empty()
    );
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left_out,
        [
            "sections[0].blocks[0].inlines: a reference to footnote -1, which is the separator, is left out",
            "notes[0].blocks[0].inlines: a reference to a footnote inside a note is left out",
            "footnote_separators.separator[0].inlines: an element in a run is left out (w:dayShort)",
            "endnote_separators.separator[0].inlines: an element in a run is left out (w:dayShort)",
        ]
    );
}

#[test]
fn passes_on_whether_a_note_s_own_mark_follows_its_reference() {
    // A note whose own mark follows its reference (`w:customMarkFollows`) has no number of
    // its own and takes none from the others (ECMA-376 Part 1, §17.11.14, and §17.11.7 for
    // endnotes), which the layout learns from the IR. The value is ST_OnOff.
    let notes = |root: &str, note: &str| {
        format!(
            r#"<w:{root} xmlns:w="{W}"><w:{note} w:id="1"><w:p><w:r><w:t>one</w:t></w:r></w:p></w:{note}><w:{note} w:id="2"><w:p><w:r><w:t>two</w:t></w:r></w:p></w:{note}></w:{root}>"#
        )
    };
    let body = r#"<w:p><w:r><w:footnoteReference w:customMarkFollows="1" w:id="1"/><w:t>*</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:endnoteReference w:customMarkFollows="true" w:id="1"/><w:t>+</w:t></w:r><w:r><w:endnoteReference w:customMarkFollows="0" w:id="2"/></w:r><w:r><w:footnoteReference w:customMarkFollows="yes" w:id="2"/></w:r><w:r><w:footnoteReference w:customMarkFollows="on" w:id="1"/><w:t>*</w:t></w:r><w:r><w:endnoteReference w:customMarkFollows="off" w:id="2"/></w:r><w:r><w:footnoteReference w:customMarkFollows="false" w:id="2"/></w:r></w:p>"#;
    let document = with_parts(
        body,
        &[
            ("footnotes", "footnotes.xml", notes("footnotes", "footnote")),
            ("endnotes", "endnotes.xml", notes("endnotes", "endnote")),
        ],
    );
    let translation = translate(&document);
    let custom_marks: Vec<bool> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .filter_map(|inline| match inline {
            ir::Inline::NoteReference { custom_mark, .. } => Some(*custom_mark),
            _ => None,
        })
        .collect();
    assert_eq!(
        custom_marks,
        [true, false, true, false, false, true, false, false]
    );
    // A value that is not ST_OnOff is reported and read as off.
    let messages: Vec<&str> = document.diagnostics().iter().map(|d| d.message()).collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].ends_with(
            r#"w:footnoteReference w:customMarkFollows="yes" is not valid; it is ignored"#
        ),
        "{messages:?}"
    );
}

#[test]
fn keeps_tables_in_notes_from_floating() {
    // Word ignores a w:tblpPr in a note (MS-OI29500 §17.4.57(b)).
    let table = r#"<w:tbl><w:tblPr><w:tblpPr w:horzAnchor="margin" w:tblpY="100"/></w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#;
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{table}<w:p/></w:footnote></w:footnotes>"#
    );
    let body = format!(r#"{table}<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    let document = with_parts(&body, &[("footnotes", "footnotes.xml", footnotes)]);
    let translation = translate(&document);
    assert!(tables(&translation)[0].props().position().is_some());
    let ir = translation.document();
    let ir::Block::Paragraph(paragraph) = &ir.sections()[0].blocks()[1] else {
        panic!("a paragraph");
    };
    let ir::Inline::NoteReference { note, .. } = &paragraph.inlines()[0] else {
        panic!("a note reference");
    };
    let ir::Block::Table(in_note) = &ir.note(*note).unwrap().blocks()[0] else {
        panic!("a table");
    };
    assert!(!in_note.props().position().is_some());
}

/// How many of 31 sections, the first naming the header `header` and the others
/// inheriting it, get a copy of it; `extra` is more XML, as `(relationship, part)`.
fn header_copies(header: &str, styles: Option<String>, extra: &[(&str, &str, String)]) -> usize {
    let header = format!(r#"<w:hdr xmlns:w="{W}">{header}</w:hdr>"#);
    let section = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId0"/></w:sectPr></w:pPr></w:p>"#;
    let body = format!("{}<w:p/>", section.repeat(30));
    let mut parts = vec![("header", "header1.xml", header)];
    if let Some(styles) = styles {
        parts.push(("styles", "styles.xml", styles));
    }
    parts.extend(extra.iter().cloned());
    let translation = translate(&with_parts(&body, &parts));
    let with_header = translation
        .document()
        .sections()
        .iter()
        .filter(|section| !section.headers().primary().is_empty())
        .count();
    let listed = translation
        .left_out()
        .iter()
        .filter(|entry| entry.message().starts_with("a header is left out"))
        .count();
    assert_eq!(with_header + listed, 31);
    with_header
}

#[test]
fn bounds_header_copies_by_every_allocation_they_make() {
    // In tests the copies may take 1 MiB, or as much as the document's XML. Each header
    // below is small as XML, or small as blocks and inlines, but each copy takes several
    // hundred kilobytes, in a different part of the IR each time.
    let paragraph = |inner: &str| format!("<w:p>{inner}</w:p>");
    // A table of 50,000 grid columns: 400,000 bytes of grid.
    let grid = format!(
        "<w:tbl><w:tblGrid>{}</w:tblGrid><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>",
        r#"<w:gridCol w:w="10"/>"#.repeat(50_000)
    );
    assert!(header_copies(&grid, None, &[]) <= 3);
    // 1,000 empty paragraphs whose defaults give 64 tab stops each.
    let tabs: String = (1..=64)
        .map(|n| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, n * 100))
        .collect();
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:pPrDefault><w:pPr><w:tabs>{tabs}</w:tabs></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#
    );
    assert!(header_copies(&"<w:p/>".repeat(1_000), Some(styles), &[]) <= 1);
    // 500 fields named by 1,000 bytes, and 500 PAGE fields whose number format is named
    // by 1,000 bytes.
    let name = "N".repeat(1_000);
    let names = paragraph(
        &format!(r#"<w:fldSimple w:instr="{name}"><w:r><w:t>r</w:t></w:r></w:fldSimple>"#)
            .repeat(500),
    );
    assert!(header_copies(&names, None, &[]) <= 2);
    let formats = paragraph(
        &format!(r#"<w:fldSimple w:instr="PAGE \* {name}"><w:r><w:t>1</w:t></w:r></w:fldSimple>"#)
            .repeat(500),
    );
    assert!(header_copies(&formats, None, &[]) <= 2);
    // 2,000 symbols whose font is named by 250 bytes.
    let symbols = paragraph(&format!(
        r#"<w:r>{}</w:r>"#,
        format!(r#"<w:sym w:font="{}" w:char="F020"/>"#, "S".repeat(250)).repeat(2_000)
    ));
    assert!(header_copies(&symbols, None, &[]) <= 2);
    // The text of a table's cell, and of a field's result: 200,000 bytes.
    let text = "t".repeat(200_000);
    let cell = format!(
        "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/>"
    );
    assert!(header_copies(&cell, None, &[]) <= 6);
    let result = paragraph(&format!(
        r#"<w:fldSimple w:instr="PAGE"><w:r><w:t>{text}</w:t></w:r></w:fldSimple>"#
    ));
    assert!(header_copies(&result, None, &[]) <= 6);
    // The XML of every part counts toward what the copies may take: 3,000,000 bytes of
    // footnotes let the 200,000-byte header be copied about three times as often.
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:footnote></w:footnotes>"#,
        "f".repeat(3_000_000)
    );
    let copies = header_copies(
        &paragraph(&format!("<w:r><w:t>{text}</w:t></w:r>")),
        None,
        &[("footnotes", "footnotes.xml", footnotes)],
    );
    assert!((14..=16).contains(&copies), "{copies}");
}

#[test]
fn lists_every_reference_left_out_and_places_notes_in_their_order() {
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:footnote><w:footnote w:type="separator" w:id="-2"><w:p><w:r><w:t>second separator</w:t></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote><w:footnote w:type="continuationNotice" w:id="3"><w:p><w:r><w:t>continued</w:t></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>one</w:t></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let references = r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:footnoteReference w:id="5"/></w:r><w:r><w:footnoteReference w:id="-1"/></w:r></w:p>"#;
    let body = format!(
        r#"{}<w:p><w:r><w:footnoteReference w:id="0"/></w:r><w:r><w:footnoteReference w:id="3"/></w:r></w:p>"#,
        references.repeat(2)
    );
    let translation = translate(&with_parts(
        &body,
        &[("footnotes", "footnotes.xml", footnotes)],
    ));
    let left_out: Vec<String> = translation
        .left_out()
        .iter()
        .map(ToString::to_string)
        .collect();
    // Each reference left out is listed, the second paragraph's too. Places in notes
    // count the notes added: the reference inside the second is in notes[1]. The
    // separator holds a reference too, which is left out as one inside a note.
    assert_eq!(
        left_out,
        [
            "notes[1].blocks[0].inlines: a reference to a footnote inside a note is left out",
            "sections[0].blocks[0].inlines: a reference to footnote 5, which the document does not have, is left out",
            "sections[0].blocks[0].inlines: a reference to footnote -1, which is the separator, is left out",
            "sections[0].blocks[1].inlines: a reference to footnote 5, which the document does not have, is left out",
            "sections[0].blocks[1].inlines: a reference to footnote -1, which is the separator, is left out",
            "sections[0].blocks[2].inlines: a reference to footnote 0, which is the continuation separator, is left out",
            "sections[0].blocks[2].inlines: a reference to footnote 3, which is the continuation notice, is left out",
            "footnote_separators.separator[0].inlines: a reference to a footnote inside a note is left out",
        ]
    );
    // The first separator counts.
    let separators = translation
        .document()
        .note_separators(ir::NoteKind::Footnote);
    let ir::Block::Paragraph(line) = &separators.separator()[0] else {
        panic!("a paragraph");
    };
    assert!(matches!(line.inlines()[0], ir::Inline::Separator { .. }));
    assert_eq!(line.inlines().len(), 1);
}

#[test]
fn bounds_a_note_s_tables_by_the_tables_around_its_reference() {
    let nested = |depth: usize, inner: &str| {
        format!(
            "{}{inner}{}",
            "<w:tbl><w:tr><w:tc>".repeat(depth),
            "</w:tc></w:tr></w:tbl><w:p/>".repeat(depth)
        )
    };
    let note_depth = |around: usize, inside: usize| {
        let footnotes = format!(
            r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{}</w:footnote></w:footnotes>"#,
            nested(inside, "<w:p/>")
        );
        let body = nested(
            around,
            r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
        );
        let translation = translate(&with_parts(
            &body,
            &[("footnotes", "footnotes.xml", footnotes)],
        ));
        // The note, through the reference at the bottom of the body's tables.
        let mut blocks = translation.document().sections()[0].blocks();
        while let Some(ir::Block::Table(table)) = blocks.first() {
            blocks = table.rows()[0].cells()[0].blocks();
        }
        let ir::Block::Paragraph(paragraph) = &blocks[0] else {
            panic!("a paragraph");
        };
        let ir::Inline::NoteReference { note, .. } = &paragraph.inlines()[0] else {
            panic!("a note reference");
        };
        let note = translation.document().note(*note).unwrap();
        let mut depth = 0;
        let mut blocks = note.blocks();
        while let Some(ir::Block::Table(table)) = blocks.first() {
            depth += 1;
            blocks = table.rows()[0].cells()[0].blocks();
        }
        let listed: Vec<String> = translation
            .left_out()
            .iter()
            .map(ToString::to_string)
            .collect();
        (depth, listed)
    };
    // A note's tables count their depth on from the tables around its reference, which
    // bounds the translation's recursion by the IR's limit: 75 around and 30 inside keep
    // 25, and the rest is listed.
    let (depth, listed) = note_depth(75, 30);
    assert_eq!(depth, 25);
    // The 26th table, inside 25 others.
    let place = format!(
        "notes[0].blocks[0]{}",
        ".rows[0].cells[0].blocks[0]".repeat(25)
    );
    assert_eq!(
        listed,
        [format!(
            "{place}: a table nested more than 100 deep is left out"
        )]
    );
    // 83 around a note of 83 reaches the cap of 100, as every deeper case the default
    // limits allow does, and translates within a test thread's stack.
    let (depth, _) = note_depth(83, 83);
    assert_eq!(depth, 17);
}

#[test]
fn translates_pictures_with_their_images() {
    use super::drawing::{
        bare_floating_picture, floating_picture, group, inline_picture, picture_of_negative_width,
        with_images,
    };
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}{}{}{}</w:p>",
        inline_picture("rIdPng"),
        floating_picture("rIdPng"),
        inline_picture("rIdJpeg"),
        inline_picture("rIdEmf"),
        inline_picture("rIdGif"),
        inline_picture("rIdGone"),
        inline_picture("rIdNone"),
        group("rIdJpeg"),
        bare_floating_picture("rIdPng"),
        picture_of_negative_width("rIdPng"),
    );
    let translation = translate(&with_images(&body));
    let ir = translation.document();
    let picture = |inline: &ir::Inline| -> ir::Picture {
        let content = match inline {
            ir::Inline::Object(object) => object.content(),
            ir::Inline::Anchored(object) => object.content(),
            other => panic!("not an object: {other:?}"),
        };
        match content {
            ir::ObjectContent::Picture(picture) => *picture,
            other => panic!("not a picture: {other:?}"),
        }
    };
    let image = |inline: &ir::Inline| ir.image(picture(inline).image()).unwrap();
    let inlines = paragraphs(&translation)[0].inlines();
    // The group and the picture without a width are left out.
    assert_eq!(inlines.len(), 8);

    let ir::Inline::Object(object) = &inlines[0] else {
        panic!("a picture in the line");
    };
    assert_eq!(object.size(), ir::Size::new(Pt(144.0), Pt(72.0)));
    assert_eq!(
        object.effect_extent(),
        ir::Insets::default().with_top(Pt(2.0)).with_right(Pt(2.0))
    );
    let shown = picture(&inlines[0]);
    assert_eq!(
        shown.crop(),
        Some(ir::Crop::default().with_left(0.1).with_bottom(-0.05))
    );
    assert_eq!(shown.rotation(), -90.0);
    assert!(shown.flip_horizontal() && !shown.flip_vertical());
    assert_eq!(image(&inlines[0]).format(), &ir::ImageFormat::Png);
    assert_eq!(&**image(&inlines[0]).bytes(), PNG_BYTES);

    let ir::Inline::Anchored(floating) = &inlines[1] else {
        panic!("a floating picture");
    };
    assert_eq!(floating.size(), ir::Size::new(Pt(100.0), Pt(40.0)));
    assert_eq!(
        floating.horizontal(),
        ir::HorizontalAnchor::default()
            .with_relative_to(ir::HorizontalReference::Page)
            .with_placement(ir::HorizontalPlacement::Align(
                ir::AnchorHorizontalAlign::Right
            ))
    );
    assert_eq!(
        floating.vertical(),
        ir::VerticalAnchor::default()
            .with_relative_to(ir::VerticalReference::TopMargin)
            .with_placement(ir::VerticalPlacement::Offset(Pt(-10.0)))
    );
    assert_eq!(floating.wrap(), ir::Wrap::Square);
    assert!(floating.behind_text());
    assert!(!floating.layout_in_cell() && !floating.allow_overlap());
    assert_eq!(floating.z_order(), 251_659_264);
    assert_eq!(
        floating.distances(),
        ir::Insets::default().with_left(Pt(9.0))
    );
    assert_eq!(
        floating.effect_extent(),
        ir::Insets::default().with_left(Pt(72.0))
    );
    assert_eq!(
        picture(&inlines[1]),
        ir::Picture::new(picture(&inlines[0]).image())
    );

    // Formats by their signatures, whatever the package calls them, else by the content
    // type.
    assert_eq!(image(&inlines[2]).format(), &ir::ImageFormat::Jpeg);
    assert_eq!(image(&inlines[3]).format(), &ir::ImageFormat::Emf);
    assert_eq!(
        image(&inlines[4]).format(),
        &ir::ImageFormat::Other("gif".into())
    );
    // Pictures whose image the package does not have keep their frames, with one empty
    // image.
    assert_eq!(
        image(&inlines[5]).format(),
        &ir::ImageFormat::Other("missing".into())
    );
    assert!(image(&inlines[5]).bytes().is_empty());
    assert_eq!(picture(&inlines[5]).image(), picture(&inlines[6]).image());
    let ids: std::collections::HashSet<ir::ImageId> = inlines
        .iter()
        .map(|inline| picture(inline).image())
        .collect();
    assert_eq!(ids.len(), 5);

    // Where a floating picture leaves them out: from the column and the paragraph, no
    // wrapping, in the cell and overlapping.
    let ir::Inline::Anchored(bare) = &inlines[7] else {
        panic!("a floating picture");
    };
    assert_eq!(
        (bare.horizontal(), bare.vertical()),
        (
            ir::HorizontalAnchor::default()
                .with_relative_to(ir::HorizontalReference::Column)
                .with_placement(ir::HorizontalPlacement::Offset(Pt(1.0))),
            ir::VerticalAnchor::default()
                .with_relative_to(ir::VerticalReference::Paragraph)
                .with_placement(ir::VerticalPlacement::Offset(Pt(2.0)))
        )
    );
    assert_eq!(bare.wrap(), ir::Wrap::None);
    assert!(bare.layout_in_cell() && bare.allow_overlap() && !bare.behind_text());

    // The header's picture shows the image the body's do.
    let header = ir.sections()[0].headers().primary();
    let ir::Block::Paragraph(paragraph) = &header[0] else {
        panic!("a paragraph");
    };
    assert_eq!(
        picture(&paragraph.inlines()[0]).image(),
        picture(&inlines[0]).image()
    );

    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(
        left_out,
        [
            "a picture's image is not in the package: its frame is left empty",
            "a picture's image is not in the package: its frame is left empty",
            "a drawing that shows no picture (a shape, chart or group) is left out",
            "a picture without a size is left out",
        ]
    );
}

#[test]
fn translates_the_side_text_wraps_on_around_a_floating_object() {
    use super::drawing::{with_images, wrapped_picture};
    use super::vml::vml_picture;
    let vml = |side: &str| {
        vml_picture(
            "rIdPng",
            "position:absolute;width:1pt;height:1pt",
            "",
            "",
            &format!(r#"<w10:wrap type="square"{side}/>"#),
        )
    };
    let drawing = |side: &str| wrapped_picture("rIdPng", &format!(r#"<wp:wrapTight{side}/>"#));
    let sides = [
        ("bothSides", "both", ir::WrapSide::BothSides),
        ("left", "left", ir::WrapSide::Left),
        ("right", "right", ir::WrapSide::Right),
        ("largest", "largest", ir::WrapSide::Largest),
    ];
    let body: String = sides
        .iter()
        .flat_map(|(drawing_ml, side, _)| {
            [
                drawing(&format!(r#" wrapText="{drawing_ml}""#)),
                vml(&format!(r#" side="{side}""#)),
            ]
        })
        .chain([drawing(""), vml("")])
        .collect();
    let translation = translate(&with_images(&format!("<w:p>{body}</w:p>")));
    let found: Vec<(ir::Wrap, ir::WrapSide)> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| match inline {
            ir::Inline::Anchored(object) => (object.wrap(), object.wrap_side()),
            other => panic!("not a floating object: {other:?}"),
        })
        .collect();
    // Each object's side as the file names it; on both sides when it does not.
    let expected: Vec<(ir::Wrap, ir::WrapSide)> = sides
        .iter()
        .flat_map(|(_, _, side)| [(ir::Wrap::Tight, *side), (ir::Wrap::Square, *side)])
        .chain([
            (ir::Wrap::Tight, ir::WrapSide::BothSides),
            (ir::Wrap::Square, ir::WrapSide::BothSides),
        ])
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn translates_the_wrapping_polygon_of_a_floating_object_as_shares_of_its_frame() {
    use super::drawing::{with_images, wrapped_picture};
    use super::text_box::{SHAPES, p, txbx};
    use super::vml::vml_picture;
    // A diamond in the fixed space of 21600 by 21600, which Office reads the points in.
    let diamond = r#"<wp:wrapPolygon edited="1"><wp:start x="10800" y="0"/><wp:lineTo x="0" y="10800"/><wp:lineTo x="10800" y="21600"/><wp:lineTo x="21600" y="10800"/><wp:lineTo x="10800" y="0"/></wp:wrapPolygon>"#;
    let text_box = format!(
        r#"<w:r><w:drawing {SHAPES}><wp:anchor simplePos="0" relativeHeight="3" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="25400" cy="38100"/><wp:wrapThrough wrapText="bothSides">{diamond}</wp:wrapThrough><wp:docPr id="1" name="Text Box 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp>{}<wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#,
        txbx(&p("Box"))
    );
    let vml = |wrap: &str, coords: &str| {
        vml_picture(
            "rIdPng",
            "position:absolute;width:1pt;height:1pt",
            coords,
            "",
            wrap,
        )
    };
    let body = format!(
        "<w:p>{}{}{}{}{}{text_box}</w:p>",
        wrapped_picture(
            "rIdPng",
            &format!(r#"<wp:wrapTight wrapText="bothSides">{diamond}</wp:wrapTight>"#)
        ),
        // Wrapped square, a polygon is not passed on; tight without one has none either.
        wrapped_picture(
            "rIdPng",
            &format!(r#"<wp:wrapSquare wrapText="bothSides">{diamond}</wp:wrapSquare>"#)
        ),
        wrapped_picture("rIdPng", r#"<wp:wrapTight wrapText="bothSides"/>"#),
        vml(
            r#"<w10:wrap type="through"/>"#,
            r#"wrapcoords="5400 5400, 5400 16200, 16200 16200, 16200 5400""#
        ),
        vml(
            r#"<w10:wrap type="square"/>"#,
            r#"wrapcoords="0 0 0 21600 21600 0""#
        ),
    );
    let translation = translate(&with_images(&body));
    let polygons: Vec<Vec<(f64, f64)>> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| match inline {
            ir::Inline::Anchored(object) => object
                .wrap_polygon()
                .iter()
                .map(|point| (point.x(), point.y()))
                .collect(),
            other => panic!("not a floating object: {other:?}"),
        })
        .collect();
    let diamond = vec![(0.5, 0.0), (0.0, 0.5), (0.5, 1.0), (1.0, 0.5), (0.5, 0.0)];
    assert_eq!(
        polygons,
        [
            diamond.clone(),
            Vec::new(),
            Vec::new(),
            vec![(0.25, 0.25), (0.25, 0.75), (0.75, 0.75), (0.75, 0.25)],
            Vec::new(),
            diamond,
        ]
    );
}

#[test]
fn translates_vml_pictures_as_pictures_are() {
    use super::drawing::{inline_picture, with_images};
    use super::vml::{
        bare_floating_vml_picture, floating_vml_picture, inline_vml_picture, pict, vml_picture,
    };
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}{}</w:p>",
        inline_vml_picture("rIdPng"),
        floating_vml_picture("rIdJpeg"),
        bare_floating_vml_picture("rIdPng"),
        inline_picture("rIdPng"),
        vml_picture("rIdGone", "width:1pt;height:1pt", "", "", ""),
        pict(r#"<v:oval style="width:10pt;height:10pt"/>"#),
        vml_picture("rIdPng", "height:1pt", "", "", ""),
        vml_picture(
            "rIdPng",
            "width:1pt;height:1pt;visibility:hidden",
            "",
            "",
            ""
        ),
    );
    let translation = translate(&with_images(&body));
    let ir = translation.document();
    let picture = |inline: &ir::Inline| -> ir::Picture {
        let content = match inline {
            ir::Inline::Object(object) => object.content(),
            ir::Inline::Anchored(object) => object.content(),
            other => panic!("not an object: {other:?}"),
        };
        match content {
            ir::ObjectContent::Picture(picture) => *picture,
            other => panic!("not a picture: {other:?}"),
        }
    };
    let inlines = paragraphs(&translation)[0].inlines();
    // The oval, the picture without a width and the hidden one are left out.
    assert_eq!(inlines.len(), 5);

    let ir::Inline::Object(object) = &inlines[0] else {
        panic!("a picture in the line");
    };
    assert_eq!(object.size(), ir::Size::new(Pt(144.0), Pt(72.0)));
    assert_eq!(object.effect_extent(), ir::Insets::default());
    let shown = picture(&inlines[0]);
    assert_eq!(
        shown.crop(),
        Some(
            ir::Crop::default()
                .with_left(6554.0 / 65536.0)
                .with_bottom(-0.05)
        )
    );
    // Turned by -90 degrees and then mirrored, as Word does VML.
    assert_eq!(shown.rotation(), 90.0);
    assert!(shown.flip_horizontal() && !shown.flip_vertical());
    assert_eq!(
        ir.image(shown.image()).unwrap().format(),
        &ir::ImageFormat::Png
    );
    // A VML and a DrawingML picture of one part show one image.
    assert_eq!(picture(&inlines[3]).image(), shown.image());

    let ir::Inline::Anchored(floating) = &inlines[1] else {
        panic!("a floating picture");
    };
    assert_eq!(floating.size(), ir::Size::new(Pt(100.0), Pt(40.0)));
    assert_eq!(
        floating.horizontal(),
        ir::HorizontalAnchor::default()
            .with_relative_to(ir::HorizontalReference::Page)
            .with_placement(ir::HorizontalPlacement::Align(
                ir::AnchorHorizontalAlign::Right
            ))
    );
    assert_eq!(
        floating.vertical(),
        ir::VerticalAnchor::default()
            .with_relative_to(ir::VerticalReference::TopMargin)
            .with_placement(ir::VerticalPlacement::Offset(Pt(-10.0)))
    );
    assert_eq!(floating.wrap(), ir::Wrap::Square);
    assert!(floating.behind_text());
    assert!(!floating.layout_in_cell() && floating.allow_overlap());
    assert_eq!(floating.z_order(), 251_658_240);
    assert_eq!(
        floating.distances(),
        ir::Insets::default()
            .with_right(Pt(9.0))
            .with_bottom(Pt(3.0))
    );
    assert_eq!(
        ir.image(picture(&inlines[1]).image()).unwrap().format(),
        &ir::ImageFormat::Jpeg
    );

    let ir::Inline::Anchored(bare) = &inlines[2] else {
        panic!("a floating picture");
    };
    assert_eq!(
        (bare.horizontal(), bare.vertical()),
        (
            ir::HorizontalAnchor::default()
                .with_relative_to(ir::HorizontalReference::Column)
                .with_placement(ir::HorizontalPlacement::Offset(Pt(0.0))),
            ir::VerticalAnchor::default()
                .with_relative_to(ir::VerticalReference::Paragraph)
                .with_placement(ir::VerticalPlacement::Offset(Pt(0.0)))
        )
    );
    assert_eq!(bare.wrap(), ir::Wrap::None);
    assert!(bare.layout_in_cell() && bare.allow_overlap() && !bare.behind_text());

    // A picture whose image the package does not have keeps its frame, empty.
    assert_eq!(
        ir.image(picture(&inlines[4]).image()).unwrap().format(),
        &ir::ImageFormat::Other("missing".into())
    );

    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(
        left_out,
        [
            "a picture's image is not in the package: its frame is left empty",
            "a VML drawing that shows no picture or text box (a shape or group) is left out (w:pict)",
            "a picture without a size is left out",
        ]
    );
}

#[test]
fn lists_a_vml_picture_s_outline_colour_adjustments_and_text_once() {
    use super::drawing::with_images;
    use super::vml::{inline_vml_picture, pict, vml_picture};
    let listed = |runs: &[String]| -> Vec<String> {
        translate(&with_images(&format!("<w:p>{}</w:p>", runs.concat())))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .filter(|message| message.starts_with("a VML picture's"))
            .collect()
    };
    let outline = "a VML picture's outline (stroked, v:stroke) is not drawn, here and wherever else the document has one";
    let colour = "a VML picture's colour adjustments (v:imagedata, such as gain, blacklevel or grayscale) are not applied, here and wherever else the document has them";
    let text = "a VML picture's text (v:textbox) is left out, here and wherever else the document has some";
    let size = "width:1pt;height:1pt";
    // Word's picture frame is not stroked, nor are its gain of 1 and black level of 0 a
    // change, nor is a shape type it wrote in an earlier w:pict.
    assert!(
        listed(&[
            inline_vml_picture("rIdPng"),
            vml_picture("rIdPng", size, "", r#"gain="1" blacklevel="0f" grayscale="f""#, ""),
            pict(&format!(
                r##"<v:shape type="#_x0000_t75" style="{size}"><v:imagedata r:id="rIdPng"/></v:shape>"##
            )),
            vml_picture("rIdPng", size, r#"stroked="f""#, "", r#"<v:stroke joinstyle="miter"/>"#),
        ])
        .is_empty()
    );
    // A shape without a type is stroked by VML's default; v:stroke's on decides first;
    // each is listed once.
    let bare = pict(&format!(
        r#"<v:shape style="{size}"><v:imagedata r:id="rIdPng"/></v:shape>"#
    ));
    assert_eq!(listed(&[bare.clone(), bare]), [outline]);
    assert_eq!(
        listed(&[vml_picture("rIdPng", size, r#"stroked="t""#, "", "")]),
        [outline]
    );
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            r#"stroked="f""#,
            "",
            r#"<v:stroke on="t"/>"#
        )]),
        [outline]
    );
    // The washed-out look of a picture watermark, and the other adjustments.
    for data in [
        r#"gain="19661f" blacklevel="22938f""#,
        r#"blacklevel="0.1""#,
        r#"gamma="2""#,
        r#"grayscale="t""#,
        r#"bilevel="true""#,
        r#"chromakey="white""#,
        r##"embosscolor="#808080""##,
        r#"recolortarget="red""#,
    ] {
        assert_eq!(
            listed(&[vml_picture("rIdPng", size, "", data, "")]),
            [colour],
            "{data}"
        );
    }
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            "",
            "",
            "<v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox>"
        )]),
        [text]
    );
    // A shape type that does not say whether it is stroked is, by VML's default (from the
    // review of #401).
    assert_eq!(
        listed(&[pict(&format!(
            r##"<v:shapetype id="t1" coordsize="21600,21600"/><v:shape type="#t1" style="{size}"><v:imagedata r:id="rIdPng"/></v:shape>"##
        ))]),
        [outline]
    );
    // A shadow is drawn only when it is on.
    let shadow = "a VML picture's shadow (v:shadow) is not drawn, here and wherever else the document has one";
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            "",
            "",
            r#"<v:shadow on="t" color="black"/>"#
        )]),
        [shadow]
    );
    // Listed once for the document, as every entry here (from the review of #401: the
    // shadow's is the one bit above the 32 of the others).
    let shadowed = vml_picture("rIdPng", size, "", "", r#"<v:shadow on="t"/>"#);
    assert_eq!(listed(&[shadowed.clone(), shadowed]), [shadow]);
    // Office takes a blank on for true, an absent one for false (MS-OI29500, Part 4,
    // §19.1.2.18).
    assert_eq!(
        listed(&[vml_picture("rIdPng", size, "", "", r#"<v:shadow on=""/>"#)]),
        [shadow]
    );
    for off in [r#"<v:shadow on="f"/>"#, r#"<v:shadow color="black"/>"#] {
        assert!(
            listed(&[vml_picture("rIdPng", size, "", "", off)]).is_empty(),
            "{off}"
        );
    }
    // A border on any side, other than none (ECMA-376 Part 4, §19.3.2.2 to §19.3.2.5;
    // from the review of #401).
    let border = "a VML picture's border (w10:bordertop and the others) is not drawn, here and wherever else the document has one";
    for side in ["bordertop", "borderleft", "borderbottom", "borderright"] {
        let bordered = vml_picture(
            "rIdPng",
            size,
            "",
            "",
            &format!(r#"<w10:{side} type="single" width="4"/>"#),
        );
        assert_eq!(listed(&[bordered.clone(), bordered]), [border], "{side}");
    }
    assert!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            "",
            "",
            r#"<w10:bordertop type="none"/>"#
        )])
        .is_empty()
    );
    // One without a type counts, as our reading (from the re-check of #401): no source
    // says whether Word draws it, and leaving it out unlisted would be the worse error.
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            "",
            "",
            r#"<w10:bordertop width="4"/>"#
        )]),
        [border]
    );
    // Each is listed once of its own: a picture with a shadow and text lists both.
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            "",
            "",
            r#"<v:shadow on="t"/><v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox>"#
        )]),
        [shadow, text]
    );
    // A picture with all of them lists each, so no two share their mark of being listed.
    assert_eq!(
        listed(&[vml_picture(
            "rIdPng",
            size,
            r#"stroked="t""#,
            r#"gain="2""#,
            r#"<v:shadow on="t"/><w10:bordertop type="single"/><v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox>"#
        )]),
        [outline, colour, shadow, border, text]
    );
}

#[test]
fn translates_vml_pictures_whose_values_are_out_of_range_into_valid_ir() {
    // From the review of #401: a rotation of 400 digits, which is infinite as a number,
    // and negative wrap distances never reach the IR, which `translate` validates; the
    // same for lengths past ST_Coordinate's range and z-indexes at the ends of their range.
    use super::drawing::with_images;
    use super::vml::vml_picture;
    let nines = "9".repeat(400);
    let pictures = [
        vml_picture(
            "rIdPng",
            &format!("width:1pt;height:1pt;rotation:{nines}"),
            "",
            "",
            "",
        ),
        vml_picture(
            "rIdPng",
            &format!("width:1pt;height:1pt;rotation:-{nines}fd"),
            "",
            "",
            "",
        ),
        vml_picture(
            "rIdPng",
            &format!(
                "position:absolute;width:1pt;height:1pt;margin-left:{nines}pt;margin-top:-{nines}in;left:{nines}pt;z-index:-2147483648;mso-wrap-distance-left:-5pt;mso-wrap-distance-right:-0.1pt;mso-wrap-distance-top:-1in;mso-wrap-distance-bottom:{nines}pt"
            ),
            "",
            &format!(
                r#"cropleft="{nines}" croptop="2147418112f" cropright="-32768" cropbottom="-2147483648f""#
            ),
            "",
        ),
        vml_picture(
            "rIdPng",
            "position:absolute;width:2147483647pt;height:2147483647pt;margin-left:2147483647pt;z-index:2147483647",
            "",
            "",
            "",
        ),
    ];
    let translation = translate(&with_images(&format!("<w:p>{}</w:p>", pictures.concat())));
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), 4);
    let ir::Inline::Anchored(floating) = &inlines[2] else {
        panic!("a floating picture");
    };
    // A negative or unreadable wrap distance is none: 9 pt beside the picture, 0 above and
    // below, as when the style writes none.
    assert_eq!(
        floating.distances(),
        ir::Insets::default().with_left(Pt(9.0)).with_right(Pt(9.0))
    );
    assert_eq!(floating.z_order(), 0);
}

#[test]
fn a_vml_picture_mirrored_one_way_turns_the_other_way_round() {
    // `word-rules/E-picture-turned.docx`: case 13 shows a VML picture with flip:x and
    // rotation:30 turned to the left, case 04b a DrawingML one with flipH and 30 degrees
    // turned to the right.
    use super::drawing::with_images;
    use super::vml::vml_picture;
    for (style, rotation, mirrored) in [
        ("rotation:30", 30.0, (false, false)),
        ("rotation:30;flip:x", -30.0, (true, false)),
        ("rotation:30;flip:y", -30.0, (false, true)),
        ("rotation:30;flip:x y", 30.0, (true, true)),
        ("flip:x", 0.0, (true, false)),
    ] {
        let style = format!("width:20pt;height:10pt;{style}");
        let picture = vml_picture("rIdPng", &style, "", "", "");
        let translation = translate(&with_images(&format!("<w:p>{picture}</w:p>")));
        let [ir::Inline::Object(object)] = paragraphs(&translation)[0].inlines() else {
            panic!("one object");
        };
        let ir::ObjectContent::Picture(picture) = object.content() else {
            panic!("a picture");
        };
        assert_eq!(picture.rotation(), rotation, "{style}");
        assert_eq!(
            (picture.flip_horizontal(), picture.flip_vertical()),
            mirrored,
            "{style}"
        );
    }
}

#[test]
fn translates_a_vml_text_box_whose_image_data_names_no_image_as_a_text_box() {
    // From the review of #401: the footer of LibreOffice's tdf131594.docx holds a text box
    // with a v:imagedata that names no image, where Word shows only the text box's page
    // number; it was drawn as an empty picture frame of 144 by 144 pt.
    use super::drawing::with_images;
    use super::vml::pict;
    let body = format!(
        "<w:p>{}</w:p>",
        pict(
            r##"<v:shape type="#_x0000_t202" style="position:absolute;margin-left:0;margin-top:0;width:144pt;height:144pt;z-index:251659264;mso-position-horizontal:center;mso-position-horizontal-relative:margin;mso-position-vertical-relative:text" filled="f" stroked="f"><v:imagedata o:title=""/><v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox></v:shape>"##
        )
    );
    let translation = translate(&with_images(&body));
    let inlines = paragraphs(&translation)[0].inlines();
    let [ir::Inline::Anchored(object)] = inlines else {
        panic!("not one floating object: {inlines:?}");
    };
    let ir::ObjectContent::TextBox(text_box) = object.content() else {
        panic!("not a text box: {:?}", object.content());
    };
    assert_eq!(text_box.fill(), None);
    assert_eq!(text_box.outline(), None);
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn lists_the_shapes_of_a_vml_drawing_besides_its_picture() {
    // From the review of #401: a second picture or a rectangle next to the picture was
    // left out without an entry.
    use super::drawing::with_images;
    use super::vml::pict;
    let picture = |id: &str| {
        format!(
            r#"<v:shape style="width:1pt;height:1pt" stroked="f"><v:imagedata r:id="{id}"/></v:shape>"#
        )
    };
    let listed = |content: String| -> Vec<String> {
        let translation = translate(&with_images(&format!("<w:p>{}</w:p>", pict(&content))));
        assert_eq!(paragraphs(&translation)[0].inlines().len(), 1, "{content}");
        translation
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    };
    let others = "a VML drawing's shapes other than its first picture are left out (w:pict)";
    assert_eq!(
        listed(format!("{}{}", picture("rIdPng"), picture("rIdJpeg"))),
        [others]
    );
    assert_eq!(
        listed(format!(
            r#"<v:rect style="width:5pt;height:5pt"/>{}"#,
            picture("rIdPng")
        )),
        [others]
    );
    // A shape type only defines shapes; an embedded object is shown by its picture.
    assert!(
        listed(format!(
            r#"<v:shapetype id="t75" stroked="f"/>{}<o:OLEObject Type="Embed" ProgID="Package" ShapeID="_x0000_i1025" DrawAspect="Content" ObjectID="_1"/>"#,
            picture("rIdPng")
        ))
        .is_empty()
    );
}

#[test]
fn lists_a_border_around_a_vml_picture_in_the_line_only() {
    use super::drawing::with_images;
    use super::vml::{bare_floating_vml_picture, inline_vml_picture, object_preview};
    let bordered = |picture: String| {
        let body = format!(
            r#"<w:p>{}</w:p>"#,
            picture.replacen(
                "<w:r>",
                r#"<w:r><w:rPr><w:bdr w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:rPr>"#,
                1
            )
        );
        translate(&with_images(&body))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect::<Vec<_>>()
    };
    let inline = bordered(inline_vml_picture("rIdPng"));
    assert!(
        inline.iter().any(|message| message.contains("border")),
        "{inline:?}"
    );
    let floating = bordered(bare_floating_vml_picture("rIdPng"));
    assert!(
        !floating.iter().any(|message| message.contains("border")),
        "{floating:?}"
    );
    // So for the preview of an embedded object.
    let inline = bordered(object_preview("rIdPng", "width:1pt;height:1pt"));
    assert!(
        inline.iter().any(|message| message.contains("border")),
        "{inline:?}"
    );
    let floating = bordered(object_preview(
        "rIdPng",
        "position:absolute;width:1pt;height:1pt",
    ));
    assert!(
        !floating.iter().any(|message| message.contains("border")),
        "{floating:?}"
    );
}

#[test]
fn translates_pictures_whose_lengths_are_out_of_range_into_valid_ir() {
    // Lengths of 308 digits and a unit, which are infinite as numbers of points, in each
    // place a drawing has one: none reaches the IR, which `translate` validates.
    use super::drawing::{anchored, endless, with_images};
    let e = endless();
    let children = format!(
        r#"<wp:simplePos x="{e}" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{e}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{e}</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:effectExtent l="{e}" t="{e}" r="{e}" b="{e}"/><wp:wrapNone/>"#
    );
    for simple in ["0", "1"] {
        let attributes =
            format!(r#"simplePos="{simple}" distT="{e}" distB="{e}" distL="{e}" distR="{e}""#);
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            anchored("rIdPng", &attributes, &children)
        ));
        translate(&document);
    }
    let inline = format!(
        r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="{e}" cy="12700"/><wp:effectExtent l="{e}" t="0" r="0" b="0"/><wp:docPr id="1" name="p"/>{}</wp:inline></w:drawing></w:r></w:p>"#,
        super::drawing::graphic("rIdPng", "", "")
    );
    translate(&with_images(&inline));
}

#[test]
fn lists_a_cell_s_own_entries_before_those_of_its_content() {
    // A cell's properties are listed before its content, and the paragraph added to a
    // cell that ends with a table last, as a value the translation changed.
    let body = r#"<w:tbl><w:tr><w:tc><w:tcPr><w:tcFitText/></w:tcPr><w:p><w:r><w:dayShort/></w:r></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl><w:p/>"#;
    let translation = translate(&open(body));
    let entries: Vec<(String, ReportKind)> = translation
        .left_out()
        .iter()
        .map(|entry| (entry.to_string(), entry.kind()))
        .collect();
    let cell = "sections[0].blocks[0].rows[0].cells[0]";
    assert_eq!(
        entries,
        [
            (
                format!("{cell}: the cell's text fitting (w:tcFitText) is not applied"),
                ReportKind::FeatureUnsupported
            ),
            (
                format!("{cell}.blocks[0].inlines: an element in a run is left out (w:dayShort)"),
                ReportKind::FeatureUnsupported
            ),
            (
                format!("{cell}: a cell that does not end with a paragraph gets an empty one"),
                ReportKind::ValueClamped
            ),
        ]
    );
}

#[test]
fn translates_tables_with_their_style() {
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="table" w:styleId="Grid"><w:name w:val="Grid"/><w:rPr><w:b/></w:rPr><w:tblPr><w:jc w:val="center"/><w:tblBorders><w:insideH w:val="single" w:sz="8"/></w:tblBorders></w:tblPr><w:tblStylePr w:type="firstRow"><w:tblPr><w:tblCellSpacing w:w="20" w:type="dxa"/></w:tblPr><w:trPr><w:tblHeader/></w:trPr><w:tcPr><w:shd w:val="clear" w:fill="FF0000"/></w:tcPr></w:tblStylePr></w:style></w:styles>"#
    );
    let table = r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/></w:tblGrid><w:tr><w:tc><w:p/></w:tc></w:tr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"#;
    let document = with_parts(table, &[("styles", "styles.xml", styles)]);
    let translation = translate(&document);
    let table = tables(&translation)[0];
    assert_eq!(table.props().alignment(), ir::TableAlignment::Center);
    assert!(matches!(
        table.props().borders().inside_horizontal(),
        ir::BorderSide::Line(_)
    ));
    // The first row's format: the header row and the cell's shading.
    let rows = table.rows();
    assert!(rows[0].header() && !rows[1].header());
    let red = ir::ColorValue::Rgb(officewright_core::Color::rgb(255, 0, 0));
    assert_eq!(
        rows[0].cells()[0].shading(),
        Some(ir::Shading::default().with_fill(red))
    );
    assert_eq!(rows[1].cells()[0].shading(), None);
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(
        left_out,
        [
            "the table properties (cell spacing) of the table style's conditional formats are not applied"
        ]
    );
    // What the style gives the text of its cells: bold.
    let ir = translation.document();
    for row in rows {
        let ir::Block::Paragraph(paragraph) = &row.cells()[0].blocks()[0] else {
            panic!("no paragraph");
        };
        assert!(ir.run_style(paragraph.mark()).unwrap().bold());
    }
}

#[test]
fn reads_each_cell_s_properties_once() {
    // Four cells, one of which continues a horizontal merge, in a table with a style: the
    // properties in effect of each are worked out once, for its span and merge and for
    // the cell itself.
    let styles = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="table" w:styleId="Grid"><w:tcPr><w:shd w:val="clear" w:fill="FF0000"/></w:tcPr></w:style></w:styles>"#
    );
    let table = r#"<w:tbl><w:tblPr><w:tblStyle w:val="Grid"/></w:tblPr><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="1000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p/></w:tc><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr><w:tr><w:tc><w:p/></w:tc><w:tc><w:tcPr><w:gridSpan w:val="1"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl><w:p/>"#;
    let document = with_parts(table, &[("styles", "styles.xml", styles)]);
    let (translation, reads) = work_of(|work| work.cell_reads, || translate(&document));
    assert_eq!(reads, 4);
    let rows = tables(&translation)[0].rows();
    assert_eq!(rows[0].cells().len(), 1);
    assert_eq!(rows[0].cells()[0].grid_span(), 2);
    assert!(rows[1].cells()[1].shading().is_some());
}

#[test]
fn translates_the_preview_of_an_embedded_object_as_a_picture() {
    // Word shows an embedded object by its preview picture, in the line or floating; an
    // object without one, or one that holds a drawing, which Word shows in its place
    // (MS-OI29500, Part 1, §17.3.3.19(a)), is left out and listed.
    use super::drawing::with_images;
    use super::vml::{object, object_preview};
    let body = format!(
        "<w:p>{}{}{}{}{}</w:p>",
        object_preview("rIdEmf", "width:72pt;height:36pt"),
        object_preview(
            "rIdPng",
            "position:absolute;margin-left:10pt;margin-top:20pt;width:30pt;height:40pt;z-index:1;mso-position-horizontal-relative:page;mso-position-vertical-relative:page"
        ),
        object(r#"<o:OLEObject Type="Embed" ProgID="Package" r:id="rIdOle"/>"#),
        object(
            r#"<v:shape style="width:5pt;height:5pt"><v:imagedata r:id="rIdPng"/></v:shape><w:drawing/>"#
        ),
        // The drawing through Markup Compatibility, as the reader takes its fallback (from
        // the review of #437).
        object(
            r#"<v:shape style="width:5pt;height:5pt"><v:imagedata r:id="rIdPng"/></v:shape><mc:AlternateContent><mc:Choice Requires="w14"><w:r/></mc:Choice><mc:Fallback><w:drawing/></mc:Fallback></mc:AlternateContent>"#
        ),
    );
    let translation = translate(&with_images(&body));
    let ir = translation.document();
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), 2);
    let ir::Inline::Object(inline) = &inlines[0] else {
        panic!("a preview in the line");
    };
    assert_eq!(inline.size(), ir::Size::new(Pt(72.0), Pt(36.0)));
    let ir::ObjectContent::Picture(picture) = inline.content() else {
        panic!("a picture");
    };
    assert_eq!(
        ir.image(picture.image()).unwrap().format(),
        &ir::ImageFormat::Emf
    );
    let ir::Inline::Anchored(floating) = &inlines[1] else {
        panic!("a floating preview");
    };
    assert_eq!(floating.size(), ir::Size::new(Pt(30.0), Pt(40.0)));
    assert_eq!(floating.z_order(), 1);
    let listed: Vec<String> = translation
        .left_out()
        .iter()
        .map(|entry| entry.message().to_owned())
        .collect();
    assert_eq!(
        listed,
        [
            "an embedded object without a preview picture is left out (w:object)",
            "an embedded object shown by a drawing (w:drawing in w:object) is left out",
            "an embedded object shown by a drawing (w:drawing in w:object) is left out",
        ]
    );
}

#[test]
fn gives_an_object_in_the_line_the_style_of_its_run() {
    // A line of pictures alone is no lower than an empty line in the font of their run, not
    // of the paragraph's mark: Word's render of E-cell-mark-height-picture (#729).
    use super::drawing::{inline_picture, with_images};
    use super::vml::{inline_vml_picture, object_preview};
    let sized = |run: String, half_points: i32| {
        run.replacen(
            "<w:r>",
            &format!(r#"<w:r><w:rPr><w:sz w:val="{half_points}"/></w:rPr>"#),
            1,
        )
    };
    let body = format!(
        r#"<w:p><w:pPr><w:rPr><w:sz w:val="40"/></w:rPr></w:pPr>{}{}{}</w:p>"#,
        sized(inline_picture("rIdPng"), 18),
        sized(inline_vml_picture("rIdPng"), 22),
        sized(object_preview("rIdEmf", "width:72pt;height:36pt"), 26),
    );
    let translation = translate(&with_images(&body));
    let paragraph = paragraphs(&translation)[0];
    let size = |style: ir::RunStyleId| translation.document().run_style(style).unwrap().size();
    let sizes: Vec<Pt> = paragraph
        .inlines()
        .iter()
        .map(|inline| match inline {
            ir::Inline::Object(object) => size(object.style().unwrap()),
            other => panic!("not an object in the line: {other:?}"),
        })
        .collect();
    assert_eq!(sizes, [Pt(9.0), Pt(11.0), Pt(13.0)]);
    assert_eq!(size(paragraph.mark()), Pt(20.0));
}

#[test]
fn lists_a_picture_or_object_in_the_line_of_a_raised_or_lowered_run() {
    // From the review of #437: the IR places an object in the line on the baseline, so a
    // raise or a lowering of its run (w:position), which Word gives an equation's preview,
    // is listed once; a run that is not moved, an object that floats, and a moved run that
    // holds only text or a tab, which its style raises, are not (from the re-check).
    use super::drawing::{inline_picture, with_images};
    use super::vml::object_preview;
    let raised = |run: String, half_points: i32| {
        run.replacen(
            "<w:r>",
            &format!(r#"<w:r><w:rPr><w:position w:val="{half_points}"/></w:rPr>"#),
            1,
        )
    };
    let listed = |runs: &[String]| -> Vec<String> {
        translate(&with_images(&format!("<w:p>{}</w:p>", runs.concat())))
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .filter(|message| message.contains("w:position"))
            .collect()
    };
    let message = "a picture or an object in the line of a raised or lowered run (w:position) is drawn on the baseline, here and wherever else the document has one";
    let equation = object_preview("rIdEmf", "width:30pt;height:20pt");
    assert_eq!(listed(&[raised(equation.clone(), -12)]), [message]);
    assert_eq!(listed(&[raised(equation.clone(), 6)]), [message]);
    assert_eq!(
        listed(&[raised(equation.clone(), -12), raised(equation.clone(), 6)]),
        [message]
    );
    let text_and_tab = r#"<w:r><w:t>a</w:t><w:tab/><w:t>b</w:t></w:r>"#.to_owned();
    assert!(listed(&[raised(text_and_tab, 2)]).is_empty());
    assert_eq!(listed(&[raised(inline_picture("rIdPng"), 4)]), [message]);
    assert_eq!(
        listed(&[raised(super::vml::inline_vml_picture("rIdPng"), -4)]),
        [message]
    );
    assert!(listed(&[raised(equation.clone(), 0), equation]).is_empty());
    let floating = object_preview(
        "rIdPng",
        "position:absolute;width:30pt;height:20pt;z-index:1",
    );
    assert!(listed(&[raised(floating, -12)]).is_empty());
    // Nor does a floating VML or DrawingML picture (from the re-check of #437).
    assert!(listed(&[raised(super::vml::floating_vml_picture("rIdPng"), -12)]).is_empty());
    assert!(listed(&[raised(super::drawing::floating_picture("rIdPng"), -12)]).is_empty());
    // An object in a hidden run is left out, as Word does not draw it (#447), so nothing
    // is listed for it.
    let hidden = object_preview("rIdEmf", "width:30pt;height:20pt").replacen(
        "<w:r>",
        r#"<w:r><w:rPr><w:vanish/><w:position w:val="-12"/></w:rPr>"#,
        1,
    );
    assert!(listed(&[hidden]).is_empty());
}

#[test]
fn gives_a_page_field_the_case_of_its_switch() {
    // #700: the case switch follows the number format, in a complex field with a result,
    // in one without, and in a simple field.
    let run = |content: &str| format!("<w:r>{content}</w:r>");
    let char = |kind: &str| run(&format!(r#"<w:fldChar w:fldCharType="{kind}"/>"#));
    let instruction =
        run(r#"<w:instrText xml:space="preserve"> PAGE \* CardText \* Caps </w:instrText>"#);
    let result = run("<w:t>One</w:t>");
    let fields = [
        [
            char("begin"),
            instruction.clone(),
            char("separate"),
            result.clone(),
            char("end"),
        ]
        .concat(),
        [char("begin"), instruction, char("end")].concat(),
        format!(r#"<w:fldSimple w:instr=" PAGE \* CardText \* Caps ">{result}</w:fldSimple>"#),
    ];
    for field in fields {
        let translation = translate(&open(&format!("<w:p>{field}</w:p>")));
        let translated = paragraphs(&translation)[0]
            .inlines()
            .iter()
            .find_map(|inline| match inline {
                ir::Inline::Field(field) => Some(field),
                _ => None,
            })
            .unwrap();
        assert_eq!(translated.kind(), &ir::FieldKind::Page, "{field}");
        assert_eq!(
            translated.format(),
            &Some(ir::NumberFormat::CardinalText),
            "{field}"
        );
        assert_eq!(translated.case(), ir::FieldCase::Caps, "{field}");
    }
}

#[test]
fn numbers_endnotes_as_the_sections_say_only_as_word_does() {
    // Word ignores the number format, start and restart of the settings' w:endnotePr, as it
    // does those of w:footnotePr: its render of word-rules/E-endnote-numbering-settings
    // numbers a section without endnote properties of its own in lower-case Roman from 1,
    // and one with lower-case letters of its own on from there (#699). The settings still
    // place the endnotes (ECMA-376 Part 1, §17.11.22).
    let settings = format!(
        r#"<w:settings xmlns:w="{W}"><w:endnotePr><w:pos w:val="sectEnd"/><w:numFmt w:val="upperRoman"/><w:numStart w:val="3"/><w:numRestart w:val="eachSect"/></w:endnotePr></w:settings>"#
    );
    let body = r#"<w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:p/><w:sectPr><w:endnotePr><w:numFmt w:val="lowerLetter"/></w:endnotePr></w:sectPr>"#;
    let document = with_parts(body, &[("settings", "settings.xml", settings)]);
    let translation = translate(&document);
    let endnotes: Vec<&ir::NoteProps> = translation
        .document()
        .sections()
        .iter()
        .map(ir::Section::endnotes)
        .collect();
    let placed = || ir::NoteProps::endnotes().with_position(ir::NotePosition::SectionEnd);
    assert_eq!(
        endnotes,
        [
            &placed(),
            &placed().with_format(ir::NumberFormat::LowerLetter)
        ]
    );
}

#[test]
fn says_which_fonts_of_the_font_table_are_for_east_asian_text() {
    // Issue #893. Shift-JIS, Hangul, Johab, GB2312 and Big5; then Western, symbol, the numbers
    // beside those five, Hebrew, Cyrillic and a font without a character set.
    let east_asian = ["80", "81", "82", "86", "88"];
    let others = ["00", "02", "7F", "83", "85", "87", "89", "B1", "CC"];
    let table: String = east_asian
        .iter()
        .chain(&others)
        .map(|set| format!(r#"<w:font w:name="{set}"><w:charset w:val="{set}"/></w:font>"#))
        .collect();
    let table = format!(r#"<w:fonts xmlns:w="{W}">{table}<w:font w:name="none"/></w:fonts>"#);
    let document = with_parts("<w:p/>", &[("fontTable", "fontTable.xml", table)]);
    let translation = translate(&document);
    let fonts = translation.document().fonts();
    assert_eq!(fonts.len(), east_asian.len() + others.len() + 1);
    let named: Vec<&str> = fonts
        .iter()
        .filter(|font| font.east_asian())
        .map(ir::FontDescription::name)
        .collect();
    assert_eq!(named, east_asian);
}

#[test]
fn passes_on_what_the_font_table_says_of_each_font() {
    let long = "L".repeat(300);
    let entries = [
        (
            r#"w:name="Helvetica Neue""#,
            r#"<w:altName w:val="Times New Roman"/><w:charset w:val="00"/><w:family w:val="auto"/><w:pitch w:val="default"/>"#,
        ),
        (
            r#"w:name="Georgia""#,
            r#"<w:family w:val="roman"/><w:pitch w:val="variable"/>"#,
        ),
        (r#"w:name="Verdana""#, r#"<w:family w:val="swiss"/>"#),
        (
            r#"w:name="Consolas""#,
            r#"<w:family w:val="modern"/><w:pitch w:val="fixed"/>"#,
        ),
        (
            r#"w:name="Fixed Roman""#,
            r#"<w:family w:val="roman"/><w:pitch w:val="fixed"/>"#,
        ),
        (r#"w:name="Modern""#, r#"<w:family w:val="modern"/>"#),
        (
            r#"w:name="MS PGothic""#,
            r#"<w:family w:val="modern"/><w:pitch w:val="variable"/>"#,
        ),
        (r#"w:name="Script""#, r#"<w:family w:val="script"/>"#),
        (
            r#"w:name="Symbol""#,
            r#"<w:charset w:val="02"/><w:family w:val="roman"/>"#,
        ),
        (r#"w:name="Bare""#, ""),
    ];
    let mut table: String = entries
        .iter()
        .map(|(name, content)| format!("<w:font {name}>{content}</w:font>"))
        .collect();
    table.push_str(&format!(
        r#"<w:font w:name="{long}"><w:altName w:val="{long}"/></w:font>"#
    ));
    let table = format!(r#"<w:fonts xmlns:w="{W}">{table}</w:fonts>"#);
    let document = with_parts("<w:p/>", &[("fontTable", "fontTable.xml", table)]);
    let translation = translate(&document);
    let fonts = translation.document().fonts();
    let designs: Vec<_> = fonts.iter().map(ir::FontDescription::design).collect();
    use ir::FontDesign::{Monospace, SansSerif, Serif, Symbol, Unknown};
    assert_eq!(
        designs,
        [
            Unknown, Serif, SansSerif, Monospace, Monospace, Monospace, SansSerif, Unknown, Symbol,
            Unknown, Unknown
        ]
    );
    assert_eq!(fonts[0].name(), "Helvetica Neue");
    assert_eq!(fonts[0].alternative_name(), Some("Times New Roman"));
    assert_eq!(fonts[1].alternative_name(), None);
    // Names are cut as those of the runs are.
    assert_eq!(fonts[10].name().len(), 256);
    assert_eq!(fonts[10].alternative_name().map(str::len), Some(256));
}
