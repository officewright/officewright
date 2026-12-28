//! The paragraph formatting in effect: [`Formats::paragraph`] and [`Paragraph::format`].

use std::sync::Arc;

use super::format::paragraphs;
use super::*;

/// A document whose body is `body`, with a styles part holding `styles` (the children
/// of `w:styles`) and a numbering part holding `numbering` (the children of
/// `w:numbering`) when given.
fn build(body: &str, styles: &str, numbering: Option<&str>) -> Document {
    let rel = |id: &str, kind: &str, target: &str| {
        format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
        )
    };
    let mut rels = rel("rId1", "styles", "styles.xml");
    let mut parts = vec![(
        "word/styles.xml".to_owned(),
        format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#),
    )];
    if let Some(numbering) = numbering {
        rels.push_str(&rel("rId2", "numbering", "numbering.xml"));
        parts.push((
            "word/numbering.xml".to_owned(),
            format!(r#"<w:numbering xmlns:w="{W}">{numbering}</w:numbering>"#),
        ));
    }
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
    );
    let mut extra = vec![("word/_rels/document.xml.rels", rels.as_str())];
    extra.extend(
        parts
            .iter()
            .map(|(name, xml)| (name.as_str(), xml.as_str())),
    );
    let document = Document::from_bytes(package(DOCUMENT, &document_xml(body), &extra)).unwrap();
    assert!(messages(&document).is_empty(), "{:?}", messages(&document));
    document
}

/// As [`build`], for a document whose damage the reader reports.
fn build_damaged(body: &str, styles: &str, numbering: &str) -> Document {
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/></Relationships>"#;
    let styles = format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#);
    let numbering = format!(r#"<w:numbering xmlns:w="{W}">{numbering}</w:numbering>"#);
    let extra = [
        ("word/_rels/document.xml.rels", rels),
        ("word/styles.xml", styles.as_str()),
        ("word/numbering.xml", numbering.as_str()),
    ];
    Document::from_bytes(package(DOCUMENT, &document_xml(body), &extra)).unwrap()
}

/// `w:docDefaults` with these paragraph properties.
fn defaults(p_pr: &str) -> String {
    format!("<w:docDefaults><w:pPrDefault><w:pPr>{p_pr}</w:pPr></w:pPrDefault></w:docDefaults>")
}

/// A style of `kind` with these paragraph properties.
fn style(kind: &str, id: &str, based_on: Option<&str>, p_pr: &str) -> String {
    let based_on = based_on.map_or_else(String::new, |id| format!(r#"<w:basedOn w:val="{id}"/>"#));
    format!(
        r#"<w:style w:type="{kind}" w:styleId="{id}"><w:name w:val="{id}"/>{based_on}<w:pPr>{p_pr}</w:pPr></w:style>"#
    )
}

/// A paragraph with the paragraph style `style` (none when empty) and these paragraph
/// properties after `w:pStyle`.
fn paragraph(style: &str, p_pr: &str) -> String {
    let p_style = if style.is_empty() {
        String::new()
    } else {
        format!(r#"<w:pStyle w:val="{style}"/>"#)
    };
    format!("<w:p><w:pPr>{p_style}{p_pr}</w:pPr><w:r><w:t>x</w:t></w:r></w:p>")
}

/// The formatting of every paragraph of the body, in order.
fn formats(document: &Document) -> Vec<ParagraphFormat> {
    let mut formats = document.formats();
    paragraphs(document)
        .into_iter()
        .map(|paragraph| formats.paragraph(paragraph))
        .collect()
}

fn tab(kind: TabKind, position: f64) -> (Option<TabKind>, f64) {
    (Some(kind), position)
}

fn tabs(format: &ParagraphFormat) -> Vec<(Option<TabKind>, f64)> {
    format
        .tabs()
        .iter()
        .map(|tab| (tab.kind(), tab.position().0))
        .collect()
}

#[test]
fn a_paragraph_without_styles_takes_the_defaults() {
    let format = open("<w:p/>")
        .sections()
        .next()
        .unwrap()
        .blocks()
        .next()
        .map(|block| {
            let Block::Paragraph(paragraph) = block else {
                panic!("a paragraph");
            };
            paragraph.format()
        });
    let format = format.unwrap();
    assert_eq!(format.style(), None);
    // Word aligns to the start when nothing gives an alignment (MS-OI29500 §17.3.1.13(a)).
    assert_eq!(format.justification(), Justification::Start);
    assert_eq!(
        (
            format.start_indent(),
            format.end_indent(),
            format.first_line_indent()
        ),
        (Pt(0.0), Pt(0.0), Pt(0.0))
    );
    assert_eq!(
        (format.before_spacing(), format.after_spacing()),
        (Pt(0.0), Pt(0.0))
    );
    assert_eq!(format.line_spacing(), LineSpacing::Multiple(1.0));
    // On when never given: ECMA-376 §17.3.1.44, §17.3.1.45, §17.3.1.32.
    assert!(format.widow_control() && format.word_wrap() && format.snap_to_grid());
    assert!(!format.keep_next() && !format.keep_lines() && !format.page_break_before());
    assert!(!format.contextual_spacing() && !format.right_to_left());
    assert_eq!(format.borders(), &ParagraphBorders::default());
    assert!(format.tabs().is_empty());
    assert_eq!(format.outline_level(), None);
    assert!(format.list().is_none());
}

#[test]
fn takes_each_property_from_the_last_level_that_gives_it() {
    let styles = [
        defaults(
            r#"<w:widowControl w:val="0"/><w:spacing w:after="160" w:line="259" w:lineRule="auto"/>"#,
        ),
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#.to_owned(),
        style("paragraph", "Base", None, r#"<w:ind w:left="720" w:right="200"/><w:jc w:val="center"/>"#),
        style("paragraph", "Heading", Some("Base"), r#"<w:keepNext/><w:spacing w:before="240"/>"#),
    ]
    .concat();
    let body = [
        paragraph("", ""),
        paragraph(
            "Heading",
            r#"<w:spacing w:after="0"/><w:ind w:right="360"/>"#,
        ),
    ]
    .concat();
    let formats = formats(&build(&body, &styles, None));
    let [plain, heading] = &formats[..] else {
        panic!("two paragraphs");
    };
    assert_eq!(plain.style(), Some("Normal"));
    assert!(!plain.widow_control());
    assert_eq!(plain.after_spacing(), Pt(8.0));
    assert_eq!(plain.line_spacing(), LineSpacing::Multiple(259.0 / 240.0));
    // Every attribute of w:ind and w:spacing is a property of its own (ECMA-376
    // §17.3.1.12).
    assert_eq!(heading.style(), Some("Heading"));
    assert_eq!(heading.justification(), Justification::Center);
    assert_eq!(
        (heading.start_indent(), heading.end_indent()),
        (Pt(36.0), Pt(18.0))
    );
    assert_eq!(
        (heading.before_spacing(), heading.after_spacing()),
        (Pt(12.0), Pt(0.0))
    );
    assert_eq!(heading.line_spacing(), LineSpacing::Multiple(259.0 / 240.0));
    assert!(heading.keep_next() && !heading.widow_control());
}

#[test]
fn resolves_first_line_and_hanging_indents() {
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "FirstLine",
            None,
            r#"<w:ind w:firstLine="720"/>"#,
        ),
        style("paragraph", "Hanging", None, r#"<w:ind w:hanging="360"/>"#),
    ]
    .concat();
    let body = [
        // In one w:ind the hanging indent wins (ECMA-376 §17.3.1.12).
        paragraph("", r#"<w:ind w:firstLine="720" w:hanging="360"/>"#),
        paragraph("FirstLine", r#"<w:ind w:hanging="180"/>"#),
        paragraph("Hanging", r#"<w:ind w:firstLine="240"/>"#),
        paragraph("Hanging", ""),
    ]
    .concat();
    let first_lines: Vec<_> = formats(&build(&body, &styles, None))
        .iter()
        .map(|format| format.first_line_indent().0)
        .collect();
    assert_eq!(first_lines, [-18.0, -9.0, 12.0, -18.0]);
}

#[test]
fn character_and_line_units_win_over_points() {
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Chars",
            None,
            r#"<w:spacing w:beforeLines="100"/><w:ind w:leftChars="200" w:hangingChars="150"/>"#,
        ),
    ]
    .concat();
    let body = [
        // A character or line unit from an earlier level wins over points of a later one
        // (MS-OI29500 §17.3.1.12(b), §17.3.1.33(a)).
        paragraph(
            "Chars",
            r#"<w:spacing w:before="240"/><w:ind w:left="1440"/>"#,
        ),
        // A character unit of 0 cancels those of the levels below (§17.3.1.12(a)).
        paragraph(
            "Chars",
            r#"<w:spacing w:beforeLines="0"/><w:ind w:leftChars="0"/>"#,
        ),
    ]
    .concat();
    let formats = formats(&build(&body, &styles, None));
    let [chars, cancelled] = &formats[..] else {
        panic!("two paragraphs");
    };
    assert_eq!(chars.start_indent_chars(), Some(200));
    assert_eq!(chars.start_indent(), Pt(72.0));
    assert_eq!(chars.first_line_indent_chars(), Some(-150));
    assert_eq!(chars.before_spacing_lines(), Some(100));
    assert_eq!(cancelled.start_indent_chars(), None);
    assert_eq!(cancelled.before_spacing_lines(), None);
    assert_eq!(cancelled.first_line_indent_chars(), Some(-150));
}

#[test]
fn adds_up_tab_stops_and_clears_those_of_lower_levels() {
    let styles = [
        defaults(r#"<w:tabs><w:tab w:val="left" w:pos="5000"/></w:tabs>"#),
        style(
            "paragraph",
            "Tabbed",
            None,
            r#"<w:tabs><w:tab w:val="left" w:pos="720"/><w:tab w:val="decimal" w:pos="2880"/></w:tabs>"#,
        ),
    ]
    .concat();
    let body = [
        paragraph("Tabbed", ""),
        paragraph(
            "Tabbed",
            r#"<w:tabs><w:tab w:val="clear" w:pos="720"/><w:tab w:val="center" w:pos="4320"/><w:tab w:val="right" w:pos="2880"/><w:tab w:val="clear" w:pos="5000"/></w:tabs>"#,
        ),
    ]
    .concat();
    let formats = formats(&build(&body, &styles, None));
    assert_eq!(
        tabs(&formats[0]),
        [
            tab(TabKind::Left, 36.0),
            tab(TabKind::Decimal, 144.0),
            tab(TabKind::Left, 250.0),
        ]
    );
    assert_eq!(
        tabs(&formats[1]),
        [tab(TabKind::Right, 144.0), tab(TabKind::Center, 216.0)]
    );
}

#[test]
fn takes_each_border_from_the_level_that_gives_it() {
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Boxed",
            None,
            r#"<w:pBdr><w:top w:val="single" w:sz="4" w:space="1" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="1" w:color="auto"/></w:pBdr><w:shd w:val="clear" w:color="auto" w:fill="EEEEEE"/>"#,
        ),
    ]
    .concat();
    let body = paragraph(
        "Boxed",
        r#"<w:pBdr><w:bottom w:val="double" w:sz="12" w:space="1" w:color="FF0000"/></w:pBdr>"#,
    );
    let format = &formats(&build(&body, &styles, None))[0];
    let borders = format.borders();
    assert_eq!(borders.top().unwrap().style(), Some(BorderStyle::Single));
    assert_eq!(borders.bottom().unwrap().style(), Some(BorderStyle::Double));
    assert!(borders.start().is_none());
    assert!(format.shading().is_some());
}

#[test]
fn takes_the_outline_level_of_built_in_headings_from_their_ids() {
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Heading2",
            None,
            r#"<w:outlineLvl w:val="5"/>"#,
        ),
        style("paragraph", "Chapter", None, r#"<w:outlineLvl w:val="3"/>"#),
        style("paragraph", "Body", None, r#"<w:outlineLvl w:val="9"/>"#),
        style(
            "paragraph",
            "Heading01",
            None,
            r#"<w:outlineLvl w:val="4"/>"#,
        ),
        style("paragraph", "Heading+1", None, ""),
        style("paragraph", "Heading9", None, ""),
    ]
    .concat();
    let body = [
        paragraph("Heading2", ""),
        paragraph("Chapter", ""),
        paragraph("Body", ""),
        paragraph("Chapter", r#"<w:outlineLvl w:val="0"/>"#),
        paragraph("Heading01", ""),
        paragraph("Heading+1", ""),
        paragraph("Heading9", ""),
    ]
    .concat();
    let levels: Vec<_> = formats(&build(&body, &styles, None))
        .iter()
        .map(ParagraphFormat::outline_level)
        .collect();
    // MS-OI29500 §17.3.1.20(a): Heading1 to Heading9 by their ids; 9 is body text.
    assert_eq!(
        levels,
        [Some(1), Some(3), None, Some(0), Some(4), None, Some(8)]
    );
}

/// An abstract numbering definition with levels 0 to 2, each indented by its number.
fn definition(id: i64, extra_level_2: &str) -> String {
    let levels: String = (0..3)
        .map(|level| {
            let indent = 720 * (level + 1);
            let extra = if level == 2 { extra_level_2 } else { "" };
            format!(
                r#"<w:lvl w:ilvl="{level}"><w:start w:val="{start}"/><w:numFmt w:val="decimal"/>{extra}<w:lvlText w:val="%{number}."/><w:lvlJc w:val="left"/><w:pPr><w:spacing w:before="999"/><w:ind w:left="{indent}" w:hanging="360"/><w:jc w:val="right"/></w:pPr></w:lvl>"#,
                start = level + 3,
                number = level + 1,
            )
        })
        .collect();
    format!(r#"<w:abstractNum w:abstractNumId="{id}">{levels}</w:abstractNum>"#)
}

#[test]
fn resolves_the_list_and_lays_its_level_between_the_style_and_direct_formatting() {
    let numbering = [
        definition(10, r#"<w:pStyle w:val="ListStyle"/>"#),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
        // ECMA-376 §17.9.18: 0 never names an instance, even one written with that id.
        r#"<w:num w:numId="0"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style("paragraph", "Indented", None, r#"<w:ind w:left="2000"/>"#),
        style(
            "paragraph",
            "ListStyle",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "StyleLevel",
            None,
            r#"<w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let numbered = |level: i64, id: i64| {
        format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{id}"/></w:numPr>"#)
    };
    let body = [
        paragraph("", &numbered(1, 1)),
        // The level's indent wins over the paragraph style's (MS-OI29500 §17.7.2(a)),
        // direct formatting over the level's.
        paragraph("Indented", &numbered(0, 1)),
        paragraph("", &format!(r#"{}<w:ind w:left="0"/>"#, numbered(0, 1))),
        // A style's list without a level: level 0, though level 2 names the style.
        paragraph("ListStyle", ""),
        // A style's list with a level: that level (MS-OI29500 §17.3.1.19(a)).
        paragraph("StyleLevel", ""),
        // Instance 0 takes the paragraph out of its style's list.
        paragraph("ListStyle", &numbered(0, 0)),
        // A missing instance and a level beyond 8 are no list.
        paragraph("", &numbered(0, 7)),
        paragraph("", &numbered(9, 1)),
        // The instance in direct formatting, the level from the style.
        paragraph("StyleLevel", r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#),
    ]
    .concat();
    let document = build(&body, &styles, Some(&numbering));
    let formats = formats(&document);
    let lists: Vec<_> = formats
        .iter()
        .map(|format| {
            format.list().map(|list| {
                (
                    list.instance(),
                    list.definition(),
                    list.level_number(),
                    list.start(),
                )
            })
        })
        .collect();
    assert_eq!(
        lists,
        [
            Some((1, Some(10), 1, 4)),
            Some((1, Some(10), 0, 3)),
            Some((1, Some(10), 0, 3)),
            Some((1, Some(10), 0, 3)),
            Some((1, Some(10), 1, 4)),
            None,
            None,
            None,
            Some((1, Some(10), 1, 4)),
        ]
    );
    let indents: Vec<_> = formats
        .iter()
        .map(|format| (format.start_indent().0, format.first_line_indent().0))
        .collect();
    assert_eq!(
        indents,
        [
            (72.0, -18.0),
            (36.0, -18.0),
            (0.0, -18.0),
            (36.0, -18.0),
            (72.0, -18.0),
            (0.0, 0.0),
            (0.0, 0.0),
            (0.0, 0.0),
            (72.0, -18.0),
        ]
    );
    // Word takes only the alignment, indentation and tabs of a level's w:pPr
    // (MS-OI29500 §17.9.22(b)): its spacing is not applied.
    assert_eq!(formats[0].justification(), Justification::Right);
    assert_eq!(formats[0].before_spacing(), Pt(0.0));
    assert_eq!(
        formats[0].list().unwrap().level(&document).unwrap().text(),
        Some("%2.")
    );
}

#[test]
fn applies_the_overrides_of_an_instance() {
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="7"/></w:lvlOverride><w:lvlOverride w:ilvl="1"><w:lvl w:ilvl="5"><w:start w:val="40"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="(%2)"/><w:pPr><w:ind w:left="3000" w:hanging="500"/></w:pPr></w:lvl></w:lvlOverride></w:num>"#.to_owned(),
    ]
    .concat();
    let numbered =
        |level: i64| format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr>"#);
    let body = [paragraph("", &numbered(0)), paragraph("", &numbered(1))].concat();
    let document = build(&body, &defaults(""), Some(&numbering));
    let formats = formats(&document);
    let start_override = formats[0].list().unwrap();
    assert_eq!(start_override.start(), 7);
    assert_eq!(start_override.level(&document).unwrap().text(), Some("%1."));
    // An override's level replaces the definition's, but Word ignores its start
    // (MS-OI29500 §17.9.25(b)).
    let replaced = formats[1].list().unwrap();
    assert_eq!(replaced.level(&document).unwrap().text(), Some("(%2)"));
    // The replacement is level 1, whatever its own w:ilvl says.
    assert_eq!(replaced.level(&document).unwrap().level(), 1);
    assert_eq!(
        replaced.level(&document).unwrap().number_format(),
        Some(NumberFormat::UpperRoman)
    );
    assert_eq!(replaced.start(), 4);
    assert_eq!(formats[1].start_indent(), Pt(150.0));
    assert_eq!(formats[1].first_line_indent(), Pt(-25.0));
}

#[test]
fn follows_the_link_of_a_numbering_style_to_its_definition() {
    let numbering = [
        definition(30, ""),
        // ECMA-376 §17.9.21: definition 20 stands for the numbering style, whose
        // instance names definition 30.
        r#"<w:abstractNum w:abstractNumId="20"><w:numStyleLink w:val="OutlineList"/></w:abstractNum>"#.to_owned(),
        r#"<w:num w:numId="3"><w:abstractNumId w:val="30"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="4"><w:abstractNumId w:val="20"/></w:num>"#.to_owned(),
        // A link that leads back to itself ends without levels.
        r#"<w:abstractNum w:abstractNumId="40"><w:numStyleLink w:val="Loop"/></w:abstractNum>"#.to_owned(),
        r#"<w:num w:numId="5"><w:abstractNumId w:val="40"/></w:num>"#.to_owned(),
        // So does a link to NoList, whose children Word ignores (MS-OI29500
        // §17.7.4.17(a)), and a definition that does not exist.
        r#"<w:abstractNum w:abstractNumId="50"><w:numStyleLink w:val="NoList"/></w:abstractNum>"#.to_owned(),
        r#"<w:num w:numId="6"><w:abstractNumId w:val="50"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="7"><w:abstractNumId w:val="99"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "numbering",
            "OutlineList",
            None,
            r#"<w:numPr><w:numId w:val="3"/></w:numPr>"#,
        ),
        style(
            "numbering",
            "Loop",
            None,
            r#"<w:numPr><w:numId w:val="5"/></w:numPr>"#,
        ),
        style(
            "numbering",
            "NoList",
            None,
            r#"<w:numPr><w:numId w:val="3"/></w:numPr>"#,
        ),
    ]
    .concat();
    let numbered =
        |id: i64| format!(r#"<w:numPr><w:ilvl w:val="1"/><w:numId w:val="{id}"/></w:numPr>"#);
    let body = [
        paragraph("", &numbered(4)),
        paragraph("", &numbered(5)),
        paragraph("", &numbered(6)),
        paragraph("", &numbered(7)),
    ]
    .concat();
    let document = build(&body, &styles, Some(&numbering));
    let formats = formats(&document);
    let linked = formats[0].list().unwrap();
    assert_eq!((linked.instance(), linked.definition()), (4, Some(30)));
    assert_eq!(linked.level(&document).unwrap().text(), Some("%2."));
    assert_eq!(formats[0].start_indent(), Pt(72.0));
    for format in &formats[1..] {
        let list = format.list().unwrap();
        assert_eq!((list.definition(), list.level(&document)), (None, None));
    }
}

#[test]
fn a_paragraph_of_another_document_takes_the_styles_of_its_own() {
    let first = build(
        &paragraph("P", ""),
        &[
            defaults(""),
            style("paragraph", "P", None, r#"<w:jc w:val="center"/>"#),
        ]
        .concat(),
        None,
    );
    let second = build(
        &paragraph("P", ""),
        &[
            defaults(""),
            style("paragraph", "P", None, r#"<w:jc w:val="right"/>"#),
        ]
        .concat(),
        None,
    );
    let theirs = paragraphs(&second)[0];
    let format = first.formats().paragraph(theirs);
    assert_eq!(format.justification(), Justification::Right);
    assert_eq!(format, theirs.format());
}

#[test]
fn instances_of_one_definition_share_its_levels() {
    // A document may name a definition through many instances: their levels are parsed
    // once, and only overridden ones are parsed again.
    let mut numbering = definition(10, "");
    for id in 1..=2000 {
        numbering.push_str(&format!(
            r#"<w:num w:numId="{id}"><w:abstractNumId w:val="10"/></w:num>"#
        ));
    }
    numbering.push_str(
        r#"<w:num w:numId="3000"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:lvlText w:val="*"/></w:lvl></w:lvlOverride></w:num>"#,
    );
    let body: String = (1..=2000)
        .chain([3000])
        .map(|id| {
            paragraph(
                "",
                &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#),
            )
        })
        .collect();
    let document = build(&body, &defaults(""), Some(&numbering));
    let mut formats = document.formats();
    let results: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| formats.paragraph(paragraph))
        .collect();
    assert_eq!(formats.work().definitions, 1);
    assert_eq!(formats.work().replacements, 1);
    // The instances without an override share the definition's level, laid over the
    // defaults once; the override's level gives nothing to lay.
    assert_eq!(formats.work().level_layers, 1);
    assert_eq!(formats.work().combinations, 1);
    let text = |format: &ParagraphFormat| format.list().unwrap().level(&document).unwrap().text;
    assert!(
        results[..2000]
            .iter()
            .all(|format| text(format).as_deref() == Some("%1."))
    );
    assert_eq!(text(&results[2000]).as_deref(), Some("*"));
}

#[test]
fn orders_tab_stops_and_keeps_the_last_of_one_position() {
    let body = paragraph(
        "",
        r#"<w:tabs><w:tab w:val="right" w:pos="2880"/><w:tab w:val="left" w:pos="720"/><w:tab w:val="center" w:pos="2880"/></w:tabs>"#,
    );
    let format = &formats(&build(&body, &defaults(""), None))[0];
    assert_eq!(
        tabs(format),
        [tab(TabKind::Left, 36.0), tab(TabKind::Center, 144.0)]
    );
}

#[test]
fn takes_the_list_level_of_the_document_defaults() {
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = defaults(r#"<w:numPr><w:ilvl w:val="2"/><w:numId w:val="1"/></w:numPr>"#);
    let format = &formats(&build(&paragraph("", ""), &styles, Some(&numbering)))[0];
    assert_eq!(format.list().unwrap().level_number(), 2);
}

#[test]
fn keeps_at_most_64_tab_stops_at_the_lowest_positions() {
    // [MS-DOC] 2.9.179: Word's own format adds at most 64 stops in one change. Without a
    // bound, stops every paragraph of a style inherits would cost each paragraph their
    // number.
    let stops = |from: i64, count: i64| -> String {
        let tabs: String = (0..count)
            .map(|n| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, from + 100 * n))
            .collect();
        format!("<w:tabs>{tabs}</w:tabs>")
    };
    let styles = [
        defaults(&stops(10_000, 100)),
        style("paragraph", "Tabbed", None, &stops(100, 100)),
    ]
    .concat();
    let body = [paragraph("Tabbed", ""), paragraph("Tabbed", &stops(50, 3))].concat();
    let mut results = formats(&build(&body, &styles, None));
    // Stops at one level only, with nothing to merge them with.
    results.extend(formats(&build(
        &paragraph("", &stops(100, 100)),
        &defaults(""),
        None,
    )));
    for format in &results {
        assert_eq!(format.tabs().len(), 64);
        assert!(
            format
                .tabs()
                .windows(2)
                .all(|pair| pair[0].position().0 < pair[1].position().0)
        );
    }
    assert_eq!(results[0].tabs()[0].position(), Pt(5.0));
    assert_eq!(results[0].tabs()[63].position(), Pt(320.0));
    // The paragraph's own stops come first by position.
    assert_eq!(results[1].tabs()[0].position(), Pt(2.5));
    assert_eq!(results[1].tabs()[1].position(), Pt(5.0));
    assert_eq!(results[2].tabs()[63].position(), Pt(320.0));
}

#[test]
fn follows_each_link_once_and_shares_the_levels_it_leads_to() {
    // 300 definitions that only link to one numbering style, two instances of each and
    // two paragraphs per instance: the links are followed once per definition and the
    // definition they lead to is parsed once.
    let mut numbering = definition(9000, "");
    numbering.push_str(r#"<w:num w:numId="1000"><w:abstractNumId w:val="9000"/></w:num>"#);
    for id in 1..=300 {
        numbering.push_str(&format!(
            r#"<w:abstractNum w:abstractNumId="{id}"><w:numStyleLink w:val="Linked"/></w:abstractNum><w:num w:numId="{id}"><w:abstractNumId w:val="{id}"/></w:num><w:num w:numId="{}"><w:abstractNumId w:val="{id}"/></w:num>"#,
            id + 2000
        ));
    }
    let styles = [
        defaults(""),
        style(
            "numbering",
            "Linked",
            None,
            r#"<w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs><w:numPr><w:numId w:val="1000"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body: String = (1..=300)
        .flat_map(|id| [id, id, id + 2000, id + 2000])
        .map(|id| {
            paragraph(
                "",
                &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#),
            )
        })
        .collect();
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    let lists: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| formats.paragraph(paragraph).list().cloned().unwrap())
        .collect();
    assert!(lists.iter().all(|list| list.definition() == Some(9000)));
    assert!(
        lists
            .iter()
            .all(|list| list.level(&document).unwrap().text() == Some("%1."))
    );
    // Each linking definition's link is read once, and so is the definition they reach.
    assert_eq!(formats.work().links, 301);
    assert_eq!(formats.work().numbering_styles, 1);
    assert_eq!(formats.work().definitions, 1);
}

#[test]
fn reads_only_the_overrides_of_the_levels_paragraphs_use() {
    // Overrides of every level, and many of levels that do not exist: only the level the
    // paragraphs use is replaced, once.
    let mut overrides: String = (0..9)
        .map(|level| {
            format!(
                r#"<w:lvlOverride w:ilvl="{level}"><w:lvl w:ilvl="{level}"><w:lvlText w:val="R{level}"/></w:lvl></w:lvlOverride>"#
            )
        })
        .collect();
    for level in 100..1100 {
        overrides.push_str(&format!(
            r#"<w:lvlOverride w:ilvl="{level}"><w:lvl w:ilvl="0"/></w:lvlOverride>"#
        ));
    }
    let numbering = [
        definition(10, ""),
        format!(r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/>{overrides}</w:num>"#),
    ]
    .concat();
    let item = paragraph(
        "",
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
    );
    let body = [item.as_str(); 50].concat();
    let document = build(&body, &defaults(""), Some(&numbering));
    let mut formats = document.formats();
    for paragraph in paragraphs(&document) {
        let format = formats.paragraph(paragraph);
        assert_eq!(
            format.list().unwrap().level(&document).unwrap().text(),
            Some("R0")
        );
    }
    assert_eq!(formats.work().replacements, 1);
}

#[test]
fn works_out_each_list_definition_once() {
    // 400 list paragraphs of one style, which a level of the definition names in its
    // w:pStyle: the definition is parsed once.
    let numbering = [
        definition(10, r#"<w:pStyle w:val="Body"/>"#),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Body",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr><w:jc w:val="both"/>"#,
        ),
    ]
    .concat();
    let body = paragraph("Body", "").repeat(400);
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    let results: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| formats.paragraph(paragraph))
        .collect();
    // The list level's alignment wins over the style's (MS-OI29500 §17.7.2(a)).
    assert!(results.iter().all(|format| {
        format.justification() == Justification::Right && format.list().unwrap().level_number() == 0
    }));
    // The paragraphs share the style's id rather than copying it: an id may be long.
    let id = results[0].style.clone().unwrap();
    assert!(
        results
            .iter()
            .all(|format| Arc::ptr_eq(format.style.as_ref().unwrap(), &id))
    );
    assert_eq!(formats.work().definitions, 1);
    assert_eq!(formats.work().combinations, 1);
}

#[test]
fn a_style_that_names_a_list_gives_its_own_indents_before_the_list_level() {
    // Level 0 has 36 pt with 18 pt hanging, level 1 has 72.
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let list = |id: i64| format!(r#"<w:numPr><w:numId w:val="{id}"/></w:numPr>"#);
    let level = |level: i64| format!(r#"<w:numPr><w:ilvl w:val="{level}"/></w:numPr>"#);
    let named = |id: &str, based_on: Option<&str>, properties: &str| {
        style("paragraph", id, based_on, properties)
    };
    let styles = [
        defaults(""),
        named("Base", None, r#"<w:ind w:left="280" w:hanging="180"/>"#),
        // As ListBullet and Listcheckbox of business/letter-cfpb-validation-notice.docx.
        named(
            "Bullet",
            Some("Base"),
            &format!(r#"{}<w:ind w:left="200"/>"#, list(1)),
        ),
        named("Checkbox", Some("Bullet"), &list(2)),
        named("Plain", Some("Bullet"), ""),
        named("Hanging", Some("Bullet"), r#"<w:ind w:hanging="100"/>"#),
        named("Moved", Some("Bullet"), r#"<w:ind w:left="400"/>"#),
        named(
            "First",
            None,
            &format!(r#"{}<w:ind w:firstLine="60" w:right="80"/>"#, list(1)),
        ),
        // As Heading3 and Heading2 of business/contract-usds-agile-task-order.docx.
        named("Deeper", Some("Bullet"), &level(1)),
        named(
            "DeeperMoved",
            Some("Bullet"),
            &format!(r#"{}<w:ind w:left="400"/>"#, level(1)),
        ),
        named(
            "DeeperHanging",
            Some("Deeper"),
            r#"<w:ind w:hanging="100"/>"#,
        ),
        // The level below the style that names the list.
        named(
            "Level",
            None,
            &format!(r#"{}<w:ind w:left="600"/>"#, level(1)),
        ),
        named("Listed", Some("Level"), &list(1)),
    ]
    .concat();
    let cases = [
        // The left indent of the style, the hanging one of the level: what the style
        // inherits comes below the level.
        ("Bullet", String::new(), (10.0, -18.0, 0.0)),
        // It names another list and gives no indent: all is the level's.
        ("Checkbox", String::new(), (36.0, -18.0, 0.0)),
        // Styles based on the one that names the list.
        ("Plain", String::new(), (10.0, -18.0, 0.0)),
        ("Hanging", String::new(), (10.0, -5.0, 0.0)),
        ("Moved", String::new(), (20.0, -18.0, 0.0)),
        ("First", String::new(), (36.0, 3.0, 4.0)),
        // A style that gives another level of the list has that level's indents, and
        // before them only its own and those of the styles based on it.
        ("Deeper", String::new(), (72.0, -18.0, 0.0)),
        ("DeeperMoved", String::new(), (20.0, -18.0, 0.0)),
        ("DeeperHanging", String::new(), (72.0, -5.0, 0.0)),
        ("Listed", String::new(), (72.0, -18.0, 0.0)),
        // A list in direct formatting, the same one too, comes above the whole style.
        ("Bullet", list(1), (36.0, -18.0, 0.0)),
        ("Bullet", list(2), (36.0, -18.0, 0.0)),
        // So does a level alone, the style's own too.
        ("Bullet", level(1), (72.0, -18.0, 0.0)),
        ("Bullet", level(0), (36.0, -18.0, 0.0)),
        ("DeeperMoved", level(1), (72.0, -18.0, 0.0)),
        // Direct indents come above all.
        (
            "Bullet",
            r#"<w:ind w:hanging="40"/>"#.to_owned(),
            (10.0, -2.0, 0.0),
        ),
        // Out of the list, the style's own and inherited indents.
        ("Bullet", list(0), (10.0, -9.0, 0.0)),
    ];
    let body: String = cases
        .iter()
        .map(|(style, direct, _)| paragraph(style, direct))
        .collect();
    let formats = formats(&build(&body, &styles, Some(&numbering)));
    assert_eq!(formats.len(), cases.len());
    for (format, (style, direct, expected)) in formats.iter().zip(&cases) {
        let indents = (
            format.start_indent().0,
            format.first_line_indent().0,
            format.end_indent().0,
        );
        assert_eq!(indents, *expected, "{style} {direct}");
    }
}

#[test]
fn reads_each_on_off_property_from_its_own_element() {
    // One paragraph per property, the property set at the style level; every other
    // property keeps its default. Widow control, word wrap and snapping to the grid are
    // on when not given, so the style turns those off.
    type Getter = fn(&ParagraphFormat) -> bool;
    let flags: [(&str, Getter, bool); 11] = [
        ("keepNext", ParagraphFormat::keep_next, false),
        ("keepLines", ParagraphFormat::keep_lines, false),
        ("pageBreakBefore", ParagraphFormat::page_break_before, false),
        ("widowControl", ParagraphFormat::widow_control, true),
        (
            "suppressLineNumbers",
            ParagraphFormat::suppress_line_numbers,
            false,
        ),
        (
            "suppressAutoHyphens",
            ParagraphFormat::suppress_auto_hyphens,
            false,
        ),
        (
            "contextualSpacing",
            ParagraphFormat::contextual_spacing,
            false,
        ),
        ("mirrorIndents", ParagraphFormat::mirror_indents, false),
        ("wordWrap", ParagraphFormat::word_wrap, true),
        ("bidi", ParagraphFormat::right_to_left, false),
        ("snapToGrid", ParagraphFormat::snap_to_grid, true),
    ];
    for (element, _, default) in &flags {
        let written = if *default {
            format!(r#"<w:{element} w:val="0"/>"#)
        } else {
            format!("<w:{element}/>")
        };
        let styles = [defaults(""), style("paragraph", "Flag", None, &written)].concat();
        let format = &formats(&build(&paragraph("Flag", ""), &styles, None))[0];
        for (other, getter, other_default) in &flags {
            let expected = if other == element {
                !other_default
            } else {
                *other_default
            };
            assert_eq!(getter(format), expected, "w:{other} with w:{element} set");
        }
    }
}

#[test]
fn takes_each_border_and_unit_from_the_level_that_gives_it() {
    let border = |side: &str, kind: &str| {
        format!(r#"<w:{side} w:val="{kind}" w:sz="4" w:space="1" w:color="auto"/>"#)
    };
    let styles = [
        defaults(&format!(
            r#"<w:pBdr>{}{}</w:pBdr><w:spacing w:beforeAutospacing="1" w:afterLines="50"/><w:ind w:rightChars="100"/>"#,
            border("between", "dotted"),
            border("bar", "dashed"),
        )),
        style(
            "paragraph",
            "Sides",
            None,
            &format!(
                r#"<w:pBdr>{}{}</w:pBdr><w:spacing w:afterAutospacing="1"/><w:ind w:right="200"/>"#,
                border("left", "double"),
                border("right", "thick"),
            ),
        ),
    ]
    .concat();
    // Direct formatting gives other attributes of the same elements: what the levels
    // below give stays.
    let body = paragraph(
        "Sides",
        &format!(
            r#"<w:pBdr>{}{}</w:pBdr><w:spacing w:line="300" w:lineRule="auto"/><w:ind w:left="100" w:firstLineChars="100" w:hangingChars="200"/>"#,
            border("top", "single"),
            border("bottom", "wave"),
        ),
    );
    let format = &formats(&build(&body, &styles, None))[0];
    let borders = format.borders();
    let side = |border: Option<&Border>| border.and_then(Border::style);
    assert_eq!(
        [
            side(borders.top()),
            side(borders.bottom()),
            side(borders.start()),
            side(borders.end()),
            side(borders.between()),
            side(borders.bar()),
        ],
        [
            Some(BorderStyle::Single),
            Some(BorderStyle::Wave),
            Some(BorderStyle::Double),
            Some(BorderStyle::Thick),
            Some(BorderStyle::Dotted),
            Some(BorderStyle::Dashed),
        ]
    );
    assert_eq!(format.end_indent_chars(), Some(100));
    assert_eq!(format.end_indent(), Pt(10.0));
    assert_eq!(format.after_spacing_lines(), Some(50));
    assert!(format.before_auto_spacing() && format.after_auto_spacing());
    // In one w:ind the hanging indent wins in character units too (ECMA-376 §17.3.1.12).
    assert_eq!(format.first_line_indent_chars(), Some(-200));
}

#[test]
fn adds_the_tab_stops_of_the_list_level() {
    let level = r#"<w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:tabs><w:tab w:val="num" w:pos="1080"/></w:tabs><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl>"#;
    let numbering = format!(
        r#"<w:abstractNum w:abstractNumId="10">{level}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#
    );
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Tabbed",
            None,
            r#"<w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs>"#,
        ),
    ]
    .concat();
    let body = paragraph(
        "Tabbed",
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:tabs><w:tab w:val="right" w:pos="2880"/></w:tabs>"#,
    );
    let format = &formats(&build(&body, &styles, Some(&numbering)))[0];
    assert_eq!(
        tabs(format),
        [
            tab(TabKind::Left, 36.0),
            tab(TabKind::Number, 54.0),
            tab(TabKind::Right, 144.0),
        ]
    );
}

#[test]
fn takes_the_level_the_style_writes_before_the_level_that_names_the_style() {
    // The cases of word-rules/E-list-level-inherit.docx, with the list level and indents
    // of Word's reference (formatting.json). In case 04 the style writes level 0 and
    // level 2 of its list names the style: Word takes level 0, not the level of w:pStyle
    // that ECMA-376 §17.9.23 gives (#279).
    let levels = |definition: i64, linked: &str| {
        let levels: String = (0..3)
            .map(|level| {
                let p_style = if level == 2 && !linked.is_empty() {
                    format!(r#"<w:pStyle w:val="{linked}"/>"#)
                } else {
                    String::new()
                };
                format!(
                    r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="decimal"/>{p_style}<w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                    720 * (level + 1)
                )
            })
            .collect();
        format!(r#"<w:abstractNum w:abstractNumId="{definition}">{levels}</w:abstractNum>"#)
    };
    let numbering = [
        levels(0, ""),
        levels(1, "Linked"),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "StyleLevel1",
            None,
            r#"<w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "StyleNoLevel",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "Linked",
            None,
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr>"#,
        ),
    ]
    .concat();
    let num_pr = |inside: &str| format!("<w:numPr>{inside}</w:numPr>");
    let body = [
        paragraph("StyleLevel1", ""),
        paragraph("StyleLevel1", &num_pr(r#"<w:numId w:val="1"/>"#)),
        paragraph("StyleLevel1", &num_pr(r#"<w:ilvl w:val="2"/>"#)),
        paragraph("Linked", ""),
        paragraph("StyleNoLevel", ""),
        paragraph("", &num_pr(r#"<w:numId w:val="1"/>"#)),
        paragraph("StyleLevel1", &num_pr(r#"<w:numId w:val="0"/>"#)),
        paragraph("StyleLevel1", &num_pr(r#"<w:numId w:val="2"/>"#)),
    ]
    .concat();
    let found: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| {
            (
                format
                    .list()
                    .map(|list| (list.instance(), list.level_number())),
                format.start_indent().0,
                format.first_line_indent().0,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some((1, 1)), 72.0, -18.0),
            (Some((1, 1)), 72.0, -18.0),
            (Some((1, 2)), 108.0, -18.0),
            (Some((2, 0)), 36.0, -18.0),
            (Some((1, 0)), 36.0, -18.0),
            (Some((1, 0)), 36.0, -18.0),
            (None, 0.0, 0.0),
            (Some((2, 1)), 72.0, -18.0),
        ]
    );
}

#[test]
fn takes_a_level_beyond_8_the_style_writes_before_the_level_that_names_the_style() {
    // From the review of #292: the style writes level 9 and level 2 of its list names
    // the style, as Heading 3 of LibreOffice's tdf141966_chapterNumberTortureTest.docx
    // does. The level the style writes comes first, as in case 04 of
    // word-rules/E-list-level-inherit.docx, and a level beyond 8 is no list, as one
    // written on the paragraph is: Word's render of case 03 of
    // word-rules/E-list-level-linked-no-level.docx draws no label and no indent.
    let numbering = [
        definition(10, r#"<w:pStyle w:val="Linked"/>"#),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Linked",
            None,
            r#"<w:numPr><w:ilvl w:val="9"/><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body = [
        paragraph("Linked", ""),
        paragraph(
            "",
            r#"<w:numPr><w:ilvl w:val="9"/><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let lists: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| format.list().map(|list| list.level_number()))
        .collect();
    assert_eq!(lists, [None, None]);
}

#[test]
fn takes_level_0_for_a_style_without_a_level_whose_list_names_it() {
    // The cases of word-rules/E-list-level-linked-no-level.docx, with the list level and
    // indents of Word's reference (formatting.json): a style that writes a list but no
    // level, which level 2 of the list names in its w:pStyle, gives level 0 (cases 01 and
    // 02), not the level that names it, as ECMA-376 §17.9.23 would; a style that writes
    // level 9 gives no list (case 03); a style based on one that writes level 0 gives
    // level 0 (case 04).
    let numbering = [
        definition(0, r#"<w:pStyle w:val="LinkedNoLevel"/>"#),
        definition(1, r#"<w:pStyle w:val="LinkedLevel9"/>"#),
        definition(2, r#"<w:pStyle w:val="LinkedBasedOn"/>"#),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="3"><w:abstractNumId w:val="2"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "LinkedNoLevel",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "LinkedLevel9",
            None,
            r#"<w:numPr><w:ilvl w:val="9"/><w:numId w:val="2"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "LinkedBase",
            None,
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr>"#,
        ),
        style("paragraph", "LinkedBasedOn", Some("LinkedBase"), ""),
    ]
    .concat();
    let body = [
        paragraph("LinkedNoLevel", ""),
        paragraph("LinkedNoLevel", ""),
        paragraph("LinkedLevel9", ""),
        paragraph("LinkedBasedOn", ""),
    ]
    .concat();
    let found: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| {
            (
                format
                    .list()
                    .map(|list| (list.instance(), list.level_number())),
                format.start_indent().0,
                format.first_line_indent().0,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some((1, 0)), 36.0, -18.0),
            (Some((1, 0)), 36.0, -18.0),
            (None, 0.0, 0.0),
            (Some((3, 0)), 36.0, -18.0),
        ]
    );
}

#[test]
fn takes_level_0_for_a_paragraph_s_own_list_without_a_level_in_a_style_its_list_names() {
    // The paragraph's own w:numPr gives the list and no level, and level 2 of that list
    // names the paragraph's style, which gives no list: level 0, as for a style's list
    // without a level (cases 01 and 02 of word-rules/E-list-level-linked-no-level.docx).
    let numbering = [
        definition(10, r#"<w:pStyle w:val="Named"/>"#),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [defaults(""), style("paragraph", "Named", None, "")].concat();
    let body = paragraph("Named", r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#);
    let format = &formats(&build(&body, &styles, Some(&numbering)))[0];
    let list = format.list().unwrap();
    assert_eq!((list.instance(), list.level_number()), (1, 0));
    assert_eq!(
        (format.start_indent().0, format.first_line_indent().0),
        (36.0, -18.0)
    );
}

#[test]
fn bounds_set_and_cleared_tab_stops_apart() {
    // [MS-DOC] 2.9.179 and 2.9.180: one change adds at most 64 stops and removes at most
    // 64, so cleared stops do not take the place of set ones.
    let set: String = (1..=64)
        .map(|n| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, 100 * n))
        .collect();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Tabbed",
            None,
            &format!("<w:tabs>{set}</w:tabs>"),
        ),
    ]
    .concat();
    let clear = |count: i64| -> String {
        let cleared: String = (1..=count)
            .map(|n| format!(r#"<w:tab w:val="clear" w:pos="{}"/>"#, 100 * n))
            .collect();
        format!(r#"<w:tabs>{cleared}<w:tab w:val="right" w:pos="7000"/></w:tabs>"#)
    };
    let body = [
        paragraph("Tabbed", &clear(64)),
        paragraph("Tabbed", &clear(10)),
    ]
    .concat();
    let results = formats(&build(&body, &styles, None));
    assert_eq!(tabs(&results[0]), [tab(TabKind::Right, 350.0)]);
    assert_eq!(results[1].tabs().len(), 55);
    assert_eq!(results[1].tabs()[0].position(), Pt(55.0));
    assert_eq!(results[1].tabs()[54].position(), Pt(350.0));
}

#[test]
fn inherits_the_list_instance_and_level_through_based_on_styles() {
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Instance",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "InstanceThenLevel",
            Some("Instance"),
            r#"<w:numPr><w:ilvl w:val="2"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "Level",
            None,
            r#"<w:numPr><w:ilvl w:val="1"/></w:numPr>"#,
        ),
        style(
            "paragraph",
            "LevelThenInstance",
            Some("Level"),
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body = [
        paragraph("InstanceThenLevel", ""),
        paragraph("LevelThenInstance", ""),
    ]
    .concat();
    let levels: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| {
            format
                .list()
                .map(|list| (list.instance(), list.level_number()))
        })
        .collect();
    assert_eq!(levels, [Some((1, 2)), Some((1, 1))]);
}

#[test]
fn follows_each_link_once_through_definitions_on_the_way() {
    // 300 definitions link through NS1 to definition 500, which links through NS2 to
    // definition 600: each definition's link is read once.
    let mut numbering = definition(600, "");
    numbering.push_str(
        r#"<w:abstractNum w:abstractNumId="500"><w:numStyleLink w:val="NS2"/></w:abstractNum><w:num w:numId="5000"><w:abstractNumId w:val="500"/></w:num><w:num w:numId="6000"><w:abstractNumId w:val="600"/></w:num>"#,
    );
    for id in 1..=300 {
        numbering.push_str(&format!(
            r#"<w:abstractNum w:abstractNumId="{id}"><w:numStyleLink w:val="NS1"/></w:abstractNum><w:num w:numId="{id}"><w:abstractNumId w:val="{id}"/></w:num>"#
        ));
    }
    let styles = [
        defaults(""),
        style(
            "numbering",
            "NS1",
            None,
            r#"<w:numPr><w:numId w:val="5000"/></w:numPr>"#,
        ),
        style(
            "numbering",
            "NS2",
            None,
            r#"<w:numPr><w:numId w:val="6000"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body: String = (1..=300)
        .map(|id| {
            paragraph(
                "",
                &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#),
            )
        })
        .collect();
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    for paragraph in paragraphs(&document) {
        assert_eq!(
            formats.paragraph(paragraph).list().unwrap().definition(),
            Some(600)
        );
    }
    assert_eq!(formats.work().links, 302);
    assert_eq!(formats.work().numbering_styles, 2);
    assert_eq!(formats.work().definitions, 1);
}

#[test]
fn finds_a_paragraph_style_and_a_numbering_style_of_one_id_by_their_kinds() {
    // From the review of #775: a paragraph style X, then a numbering style X. A w:pStyle X
    // finds the paragraph style, centred, and a w:numStyleLink X the numbering style, whose
    // list is definition 600: each kind keeps its own last style of an id (#690), so the
    // numbering style after the paragraph style does not take the w:pStyle.
    let mut numbering = definition(600, "");
    numbering.push_str(
        r#"<w:num w:numId="6000"><w:abstractNumId w:val="600"/></w:num><w:abstractNum w:abstractNumId="500"><w:numStyleLink w:val="X"/></w:abstractNum><w:num w:numId="5000"><w:abstractNumId w:val="500"/></w:num>"#,
    );
    let styles = [
        defaults(""),
        style("paragraph", "X", None, r#"<w:jc w:val="center"/>"#),
        style(
            "numbering",
            "X",
            None,
            r#"<w:numPr><w:numId w:val="6000"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body = [
        paragraph("X", ""),
        paragraph(
            "",
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="5000"/></w:numPr>"#,
        ),
    ]
    .concat();
    let document = build_damaged(&body, &styles, &numbering);
    assert_eq!(
        messages(&document),
        [
            "/word/styles.xml, line 1, column 265: the style id X is repeated; a reference takes the last style with it of the kind it names"
        ]
    );
    let mut formats = document.formats();
    let found: Vec<(Justification, Option<i64>)> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| {
            let format = formats.paragraph(paragraph);
            (
                format.justification(),
                format.list().and_then(|list| list.definition()),
            )
        })
        .collect();
    assert_eq!(found[0], (Justification::Center, None));
    assert_eq!(found[1].1, Some(600));
}

#[test]
fn takes_the_first_override_of_a_level_and_the_last_num_pr_of_a_numbering_style() {
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride><w:lvlOverride w:ilvl="0"><w:startOverride w:val="9"/></w:lvlOverride></w:num>"#.to_owned(),
        definition(11, ""),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="11"/></w:num>"#.to_owned(),
        r#"<w:abstractNum w:abstractNumId="30"><w:numStyleLink w:val="Linked"/></w:abstractNum><w:num w:numId="3"><w:abstractNumId w:val="30"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        // A w:pPr with two w:numPr: the last counts, as for any paragraph properties.
        style(
            "numbering",
            "Linked",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr><w:numPr><w:numId w:val="2"/></w:numPr>"#,
        ),
    ]
    .concat();
    let numbered = |id: i64| {
        paragraph(
            "",
            &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#),
        )
    };
    let body = [numbered(1), numbered(3)].concat();
    // The reader reports the second override of level 0.
    let results = formats(&build_damaged(&body, &styles, &numbering));
    assert_eq!(results[0].list().unwrap().start(), 5);
    // Instance 3's definition links through Linked to instance 2's definition, 11.
    assert_eq!(results[1].list().unwrap().definition(), Some(11));
}

#[test]
fn an_instance_without_its_definition_has_no_levels_even_with_overrides() {
    let numbering = r#"<w:num w:numId="1"><w:abstractNumId w:val="99"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:lvlText w:val="*"/><w:pPr><w:ind w:left="2880"/></w:pPr></w:lvl></w:lvlOverride></w:num>"#;
    let body = paragraph(
        "",
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
    );
    let document = build(&body, &defaults(""), Some(numbering));
    let format = &formats(&document)[0];
    let list = format.list().unwrap();
    assert_eq!((list.definition(), list.level(&document)), (None, None));
    assert_eq!(format.start_indent(), Pt(0.0));
}

#[test]
fn takes_level_0_in_the_style_s_list_and_in_another() {
    // Definition 10's level 2 names style S, definition 20 names no style. A paragraph
    // of S without a w:ilvl of its own takes level 0 in instance 1 (definition 10), as
    // in instance 2 (definition 20): Word does not take the level that names S (cases
    // 01 and 02 of word-rules/E-list-level-linked-no-level.docx).
    let numbering = [
        definition(10, r#"<w:pStyle w:val="S"/>"#),
        definition(20, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="20"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "S",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body = [
        paragraph("S", ""),
        paragraph("S", r#"<w:numPr><w:numId w:val="2"/></w:numPr>"#),
    ]
    .concat();
    let levels: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| {
            let list = format.list().unwrap();
            (list.instance(), list.level_number())
        })
        .collect();
    assert_eq!(levels, [(1, 0), (2, 0)]);
}

#[test]
fn takes_a_list_levels_indentation_in_character_units_alone() {
    // A level whose w:ind gives only character units gives them to its paragraphs.
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:pPr><w:ind w:rightChars="150"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:pPr><w:ind w:hangingChars="250"/></w:pPr></w:lvl><w:lvl w:ilvl="2"><w:pPr><w:ind w:leftChars="350"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let body: String = (0..3)
        .map(|level| {
            paragraph(
                "",
                &format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr>"#),
            )
        })
        .collect();
    let units: Vec<_> = formats(&build(&body, &defaults(""), Some(numbering)))
        .iter()
        .map(|format| {
            (
                format.start_indent_chars(),
                format.end_indent_chars(),
                format.first_line_indent_chars(),
            )
        })
        .collect();
    assert_eq!(
        units,
        [
            (None, Some(150), None),
            (None, None, Some(-250)),
            (Some(350), None, None),
        ]
    );
}

#[test]
fn a_clear_up_a_style_chain_removes_a_stop_of_the_defaults() {
    // Base clears 64 stops where nothing is set, which fills its bound of cleared stops;
    // Derived then clears the defaults' stop at 7000 twips. Each style is laid over the
    // defaults, so the clear finds that stop.
    let clears: String = (1..=64)
        .map(|n| format!(r#"<w:tab w:val="clear" w:pos="{}"/>"#, n * 10))
        .collect();
    let styles = [
        defaults(r#"<w:tabs><w:tab w:val="left" w:pos="7000"/></w:tabs>"#),
        style(
            "paragraph",
            "Base",
            None,
            &format!("<w:tabs>{clears}</w:tabs>"),
        ),
        style(
            "paragraph",
            "Derived",
            Some("Base"),
            r#"<w:tabs><w:tab w:val="clear" w:pos="7000"/></w:tabs>"#,
        ),
    ]
    .concat();
    let body = [paragraph("Base", ""), paragraph("Derived", "")].concat();
    let formats = formats(&build(&body, &styles, None));
    assert_eq!(tabs(&formats[0]), [tab(TabKind::Left, 350.0)]);
    assert_eq!(tabs(&formats[1]), []);
}

#[test]
fn uses_only_as_many_styles_as_words_format_holds() {
    // Word's binary format holds fewer than 0x0FFE styles ([MS-DOC] 2.9.274): the
    // resolver takes the first 4,093 and leaves the rest out, as the styles of
    // paragraphs, as bases and as the default.
    let mut styles = defaults("");
    for n in 0..4092 {
        styles.push_str(&style("paragraph", &format!("S{n}"), None, ""));
    }
    styles.push_str(&style(
        "paragraph",
        "Last",
        Some("Beyond"),
        r#"<w:jc w:val="right"/>"#,
    ));
    styles.push_str(&style(
        "paragraph",
        "Beyond",
        None,
        r#"<w:jc w:val="center"/><w:ind w:left="720"/>"#,
    ));
    styles.push_str(
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="LateDefault"><w:name w:val="LateDefault"/><w:pPr><w:jc w:val="both"/></w:pPr></w:style>"#,
    );
    let body = [
        paragraph("Last", ""),
        paragraph("Beyond", ""),
        paragraph("", ""),
    ]
    .concat();
    let formats = formats(&build(&body, &styles, None));
    let found: Vec<_> = formats
        .iter()
        .map(|format| {
            (
                format.style(),
                format.justification(),
                format.start_indent(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some("Last"), Justification::Right, Pt(0.0)),
            (None, Justification::Start, Pt(0.0)),
            (None, Justification::Start, Pt(0.0)),
        ]
    );
}

#[test]
fn keeps_a_bounded_number_of_style_and_list_level_combinations() {
    // 1,100 styles each with a paragraph in a list whose level gives an indentation:
    // more combinations than the cache keeps. Every paragraph still gets its style's
    // alignment and the level's indentation, and a second pass over them finds the
    // same.
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
    ]
    .concat();
    let mut styles = defaults(r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#);
    for n in 0..1100 {
        let alignment = if n % 2 == 0 { "center" } else { "both" };
        styles.push_str(&style(
            "paragraph",
            &format!("S{n}"),
            None,
            &format!(
                r#"<w:jc w:val="{alignment}"/><w:tabs><w:tab w:val="left" w:pos="{}"/></w:tabs>"#,
                2000 + n
            ),
        ));
    }
    let body: String = (0..1100).map(|n| paragraph(&format!("S{n}"), "")).collect();
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    for pass in 0..2 {
        for (n, paragraph) in paragraphs(&document).into_iter().enumerate() {
            let format = formats.paragraph(paragraph);
            // The list level's alignment wins over the style's.
            assert_eq!(format.justification(), Justification::Right, "pass {pass}");
            assert_eq!(format.start_indent(), Pt(36.0), "pass {pass}");
            assert_eq!(
                tabs(&format),
                [tab(TabKind::Left, (2000.0 + n as f64) / 20.0)],
                "pass {pass}, paragraph {n}"
            );
            assert!(formats.kept_combinations() <= 1024);
        }
    }
    assert_eq!(formats.work().combinations, 2200);
}

#[test]
fn an_override_of_a_level_does_not_change_the_level_for_other_instances() {
    // Instances 1 and 2 use one definition; 2 replaces level 0 with one indented 2 in.
    // Paragraphs of one style in each keep their own level's indentation, in either
    // order.
    let numbering = [
        definition(10, ""),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
        r#"<w:num w:numId="2"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:pPr><w:ind w:left="2880"/></w:pPr></w:lvl></w:lvlOverride></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [defaults(""), style("paragraph", "Body", None, "")].concat();
    let item = |id: i64| {
        paragraph(
            "Body",
            &format!(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#),
        )
    };
    let body = [item(1), item(2), item(1)].concat();
    let indents: Vec<_> = formats(&build(&body, &styles, Some(&numbering)))
        .iter()
        .map(|format| format.start_indent().0)
        .collect();
    assert_eq!(indents, [36.0, 144.0, 36.0]);
}

#[test]
fn a_level_whose_template_shows_a_deeper_one_gives_a_paragraph_nothing() {
    // `word-rules/E-list-template-deeper.docx`: Word starts the items of such a level at the
    // margin. What the paragraph itself gives stays: a hypothesis until a Word render.
    let indents = |format: &str, template: &str, own: &str| {
        let level = |number: usize, template: &str, format: &str| {
            format!(
                r#"<w:lvl w:ilvl="{number}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{template}"/><w:pPr><w:tabs><w:tab w:val="num" w:pos="1080"/></w:tabs><w:ind w:left="1440" w:hanging="720"/><w:jc w:val="right"/></w:pPr></w:lvl>"#
            )
        };
        let numbering = format!(
            r#"<w:abstractNum w:abstractNumId="10">{}{}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0">{}</w:lvlOverride></w:num>"#,
            level(0, "%1.", "decimal"),
            level(1, template, format),
            level(0, template, format),
        );
        let item = |level: usize, instance: usize| {
            paragraph(
                "Body",
                &format!(
                    r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{instance}"/></w:numPr>{own}"#
                ),
            )
        };
        let styles = [defaults(""), style("paragraph", "Body", None, "")].concat();
        // An item at level 1, and one at level 0 of an instance that replaces its level 0.
        let body = [item(1, 1), item(0, 2)].concat();
        let document = build(&body, &styles, Some(&numbering));
        let given = |format: &ParagraphFormat| {
            let (start, first) = (format.start_indent().0, format.first_line_indent().0);
            (start, first, tabs(format).len(), format.justification())
        };
        formats(&document).iter().map(given).collect::<Vec<_>>()
    };
    let level = (72.0, -36.0, 1, Justification::Right);
    let nothing = (0.0, 0.0, 0, Justification::Start);
    assert_eq!(indents("decimal", "%1.%2", ""), [level, nothing]);
    assert_eq!(indents("decimal", "%1.%3", ""), [nothing, nothing]);
    assert_eq!(indents("lowerLetter", "Part %9", ""), [nothing, nothing]);
    // A bullet's text, a level 0 and a percent sign alone stand for no level.
    assert_eq!(indents("bullet", "%3", ""), [level, level]);
    assert_eq!(indents("decimal", "%1 %0 5% %", ""), [level, level]);
    // Nor does a number before the first percent sign.
    assert_eq!(indents("decimal", "5.%1", ""), [level, level]);
    let own = r#"<w:ind w:left="400"/>"#;
    let kept = (20.0, 0.0, 0, Justification::Start);
    assert_eq!(indents("decimal", "%3", own), [kept, kept]);
}

#[test]
fn a_style_on_a_based_on_cycle_still_lies_over_the_defaults() {
    // A and B are based on each other, which Word does not allow: each is taken with
    // its own properties, over the document defaults.
    let styles = [
        defaults(
            r#"<w:spacing w:after="200"/><w:tabs><w:tab w:val="left" w:pos="7000"/></w:tabs>"#,
        ),
        style("paragraph", "A", Some("B"), r#"<w:jc w:val="center"/>"#),
        style("paragraph", "B", Some("A"), r#"<w:ind w:left="720"/>"#),
    ]
    .concat();
    let body = [paragraph("A", ""), paragraph("B", "")].concat();
    for format in formats(&build(&body, &styles, None)) {
        assert_eq!(format.after_spacing(), Pt(10.0));
        assert_eq!(tabs(&format), [tab(TabKind::Left, 350.0)]);
    }
}

#[test]
fn a_replaced_level_keeps_the_start_and_restart_of_the_definitions() {
    // MS-OI29500 §17.9.25(b), §17.9.10(b): Word ignores the start and restart of an
    // override's own level.
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:start w:val="3"/><w:lvlRestart w:val="0"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:start w:val="40"/><w:lvlRestart w:val="1"/><w:lvlText w:val="(%1)"/></w:lvl></w:lvlOverride></w:num>"#;
    let body = paragraph(
        "",
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
    );
    let document = build(&body, &defaults(""), Some(numbering));
    let format = &formats(&document)[0];
    let list = format.list().unwrap();
    let level = list.level(&document).unwrap();
    assert_eq!(level.text(), Some("(%1)"));
    assert_eq!((level.start(), level.restart()), (Some(3), Some(0)));
    assert_eq!(list.start(), 3);
}

#[test]
fn a_numbering_style_naming_instance_0_leads_nowhere() {
    // Instance 0 is no list (ECMA-376 §17.9.18), even when a w:num has that id: a
    // definition linked to a numbering style that names it has no levels.
    let numbering = [
        definition(30, ""),
        r#"<w:num w:numId="0"><w:abstractNumId w:val="30"/></w:num>"#.to_owned(),
        r#"<w:abstractNum w:abstractNumId="20"><w:numStyleLink w:val="Zero"/></w:abstractNum>"#
            .to_owned(),
        r#"<w:num w:numId="4"><w:abstractNumId w:val="20"/></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        style(
            "numbering",
            "Zero",
            None,
            r#"<w:numPr><w:numId w:val="0"/></w:numPr>"#,
        ),
    ]
    .concat();
    let body = paragraph(
        "",
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr>"#,
    );
    let document = build(&body, &styles, Some(&numbering));
    let format = &formats(&document)[0];
    let list = format.list().unwrap();
    assert_eq!((list.definition(), list.level(&document)), (None, None));
    assert_eq!(format.start_indent(), Pt(0.0));
}

#[test]
fn takes_level_0_when_several_levels_name_the_style() {
    // Two levels of one definition name the style in w:pStyle, which writes no level:
    // neither is taken, as Word takes neither one level that names the style (cases 01
    // and 02 of word-rules/E-list-level-linked-no-level.docx).
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="1"><w:pStyle w:val="Item"/></w:lvl><w:lvl w:ilvl="4"><w:pStyle w:val="Item"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let styles = [
        defaults(""),
        style(
            "paragraph",
            "Item",
            None,
            r#"<w:numPr><w:numId w:val="1"/></w:numPr>"#,
        ),
    ]
    .concat();
    let format = &formats(&build(&paragraph("Item", ""), &styles, Some(numbering)))[0];
    assert_eq!(format.list().unwrap().level_number(), 0);
}

#[test]
fn a_hanging_indent_of_the_lowest_number_saturates() {
    // w:hangingChars of i64::MIN has no negative: the indent saturates, without a panic.
    let body = paragraph("", r#"<w:ind w:hangingChars="-9223372036854775808"/>"#);
    let format = &formats(&build(&body, &defaults(""), None))[0];
    assert_eq!(format.first_line_indent_chars(), Some(i64::MAX));
}

#[test]
fn reads_the_paragraph_style_as_the_paragraph_properties_do() {
    // A w:pStyle in mc:AlternateContent counts, through the branch taken (#116), and of
    // two the last wins, as Paragraph::properties reads them.
    let styles = [
        defaults(""),
        style("paragraph", "Centred", None, r#"<w:jc w:val="center"/>"#),
        style("paragraph", "Right", None, r#"<w:jc w:val="right"/>"#),
    ]
    .concat();
    let body = [
        r#"<w:p><w:pPr><mc:AlternateContent><mc:Choice Requires="w14"><w:pStyle w:val="Right"/></mc:Choice><mc:Fallback><w:pStyle w:val="Centred"/></mc:Fallback></mc:AlternateContent></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        // A choice that requires only w is taken.
        r#"<w:p><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><w:pStyle w:val="Right"/></mc:Choice><mc:Fallback><w:pStyle w:val="Centred"/></mc:Fallback></mc:AlternateContent></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Centred"/><w:pStyle w:val="Right"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        // The last w:pStyle names no style: the paragraph has the default style.
        r#"<w:p><w:pPr><w:pStyle w:val="Centred"/><w:pStyle/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
        // Of two w:pPr, the first counts.
        r#"<w:p><w:pPr><w:pStyle w:val="Right"/></w:pPr><w:pPr><w:pStyle w:val="Centred"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#,
    ]
    .concat();
    let document = build(&body, &styles, None);
    let found: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| {
            let format = paragraph.format();
            assert_eq!(
                format.style(),
                paragraph.properties().style.as_deref(),
                "the same style as the properties"
            );
            (format.style().map(str::to_owned), format.justification())
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some("Centred".to_owned()), Justification::Center),
            (Some("Right".to_owned()), Justification::Right),
            (Some("Right".to_owned()), Justification::Right),
            (None, Justification::Start),
            (Some("Right".to_owned()), Justification::Right),
        ]
    );
}

#[test]
fn reads_the_style_of_each_paragraph_once_for_the_document() {
    // Issue #143: Run::format, and a Formats asked about another paragraph between two
    // runs of one paragraph, walked the paragraph's whole w:pPr for every run. Each
    // paragraph's style is now worked out once, when the document is read.
    let styles = [
        defaults(""),
        style("paragraph", "Centred", None, r#"<w:jc w:val="center"/>"#),
    ]
    .concat();
    let filler = "<w:x/>".repeat(10_000);
    let runs = r#"<w:r><w:t>x</w:t></w:r>"#.repeat(300);
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="Centred"/>{filler}</w:pPr>{runs}</w:p><w:p><w:pPr>{filler}<w:pStyle w:val="Centred"/><w:pStyle w:val="Missing"/></w:pPr>{runs}</w:p>"#
    );
    let document = build(&body, &styles, None);
    let [first, second] = paragraphs(&document)[..] else {
        panic!("two paragraphs");
    };
    crate::model::xml::STEPS.set(0);
    let mut formats = document.formats();
    let mut calls = 0;
    for (a, b) in first.runs().zip(second.runs()) {
        // Alternating between the paragraphs, and each run on its own.
        assert_eq!(formats.run(a), a.format());
        assert_eq!(formats.run(b), b.format());
        calls += 4;
    }
    let steps = crate::model::xml::STEPS.get();
    // A walk of either w:pPr per run would take 20,000 steps or more each time; a run's
    // formatting now walks only the few elements of the defaults and the style.
    assert!(steps < calls * 100, "{steps} steps for {calls} calls");
    // The last w:pStyle counts, and one naming no style leaves the default style.
    assert_eq!(formats.paragraph(first).style(), Some("Centred"));
    assert_eq!(formats.paragraph(second).style(), None);
}

#[test]
fn a_list_level_that_gives_only_a_text_effect_gives_it_to_its_label() {
    // Word writes text effects into list levels (#339); a level that gives nothing else
    // still gives its label that.
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr><w14:glow xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:rad="63500"/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let item = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
    let document = build(&paragraph("", item), &defaults(""), Some(numbering));
    let label = document
        .formats()
        .list_label(paragraphs(&document)[0])
        .unwrap();
    assert_eq!(label.text_effects.glow, Some(true));
}

#[test]
fn a_list_level_that_gives_only_a_choice_of_figures_gives_it_to_its_label() {
    // #361: a level that gives only w14:numForm still gives its label that.
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr><w14:numForm xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:val="oldStyle"/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let item = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
    let document = build(&paragraph("", item), &defaults(""), Some(numbering));
    let label = document
        .formats()
        .list_label(paragraphs(&document)[0])
        .unwrap();
    assert_eq!(label.font_choices.number_form, Some(true));
}

#[test]
fn a_list_level_that_gives_only_ligatures_gives_them_to_its_label() {
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr><w14:ligatures xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:val="all"/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let item = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
    let document = build(&paragraph("", item), &defaults(""), Some(numbering));
    let label = document
        .formats()
        .list_label(paragraphs(&document)[0])
        .unwrap();
    assert_eq!(
        label.ligatures(),
        crate::Ligatures::from_xml("all").unwrap()
    );
}

#[test]
fn a_list_label_takes_the_paragraph_style_and_the_marks_character_style() {
    // Numbered headings take their labels' look from the paragraph style; the level
    // lies over it and sets its on/off values.
    let numbering = r#"<w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr><w:b w:val="0"/></w:rPr></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:rPr><w:sz w:val="16"/></w:rPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#;
    let styles = [
        defaults(""),
        r#"<w:style w:type="paragraph" w:styleId="Heading"><w:name w:val="Heading"/><w:rPr><w:b/><w:sz w:val="26"/></w:rPr></w:style>"#.to_owned(),
        r#"<w:style w:type="character" w:styleId="Strong"><w:name w:val="Strong"/><w:rPr><w:u w:val="single" w:color="FF0000"/><w:sz w:val="40"/></w:rPr></w:style>"#.to_owned(),
        r#"<w:style w:type="paragraph" w:styleId="Lined"><w:name w:val="Lined"/><w:rPr><w:u w:val="double" w:color="0000FF"/></w:rPr></w:style>"#.to_owned(),
    ]
    .concat();
    let item = |level: i64, r_pr: &str| {
        format!(
            r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr><w:rPr>{r_pr}</w:rPr>"#
        )
    };
    let body = [
        // The style's size and, set by the level, not its bold.
        paragraph("Heading", &item(0, "")),
        // The mark's character style: its size, not its underline
        // (word-rules/E-list-label-format.docx, case 05, #330).
        paragraph("", &item(0, r#"<w:rStyle w:val="Strong"/>"#)),
        // A level that gives only a size.
        paragraph("", &item(1, r#"<w:sz w:val="28"/>"#)),
        // Nor an underline of the paragraph style, or one written on the mark itself
        // (word-rules/E-list-label-mark-style.docx, cases 07 to 09, #816).
        paragraph("Lined", &item(0, r#"<w:rStyle w:val="Strong"/>"#)),
        paragraph("Lined", &item(0, "")),
        paragraph(
            "",
            &item(
                0,
                r#"<w:rStyle w:val="Strong"/><w:u w:val="dotted" w:color="00FF00"/>"#,
            ),
        ),
    ]
    .concat();
    let document = build(&body, &styles, Some(numbering));
    let mut formats = document.formats();
    let labels: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| formats.list_label(paragraph).unwrap())
        .collect();
    assert_eq!((labels[0].size(), labels[0].bold()), (Pt(13.0), false));
    assert!(formats.paragraph_mark(paragraphs(&document)[0]).bold());
    assert_eq!(
        (
            labels[1].size(),
            labels[1].underline(),
            labels[1].underline_color()
        ),
        (Pt(20.0), None, ColorValue::Auto)
    );
    // A run of that paragraph would be underlined, in red.
    let mark = formats.paragraph_mark(paragraphs(&document)[1]);
    assert_eq!(
        (mark.underline(), mark.underline_color()),
        (Some(UnderlineStyle::Single), ColorValue::Rgb(255, 0, 0))
    );
    assert_eq!(labels[2].size(), Pt(8.0));
    for (place, underline) in [
        (3, UnderlineStyle::Single),
        (4, UnderlineStyle::Double),
        (5, UnderlineStyle::Dotted),
    ] {
        let label = &labels[place];
        assert_eq!(
            (label.underline(), label.underline_color()),
            (None, ColorValue::Auto),
            "{place}"
        );
        let mark = formats.paragraph_mark(paragraphs(&document)[place]);
        assert_eq!(mark.underline(), Some(underline), "{place}");
    }

    // A paragraph of another document is labelled by its own document's numbering and
    // styles.
    let numbering = numbering.replace(r#"<w:sz w:val="16"/>"#, r#"<w:sz w:val="20"/>"#);
    let other = build(&paragraph("", &item(1, "")), &styles, Some(&numbering));
    let theirs = paragraphs(&other)[0];
    let label = document.formats().list_label(theirs).unwrap();
    assert_eq!(label, other.formats().list_label(theirs).unwrap());
    assert_eq!(label.size(), Pt(10.0));
}

#[test]
fn a_list_label_takes_a_highlight_of_the_mark_itself_and_what_its_level_gives() {
    // #816: word-rules/E-list-label-mark-highlight.docx, cases 01 and 02, and, for the
    // highlight of a level, E-list-label-rstyle.docx, case 02 (#308).
    let level = |ilvl: i64, r_pr: &str| {
        format!(
            r#"<w:lvl w:ilvl="{ilvl}"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr>{r_pr}</w:rPr></w:lvl>"#
        )
    };
    let numbering = format!(
        r#"<w:abstractNum w:abstractNumId="10">{}{}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#,
        level(0, ""),
        level(
            1,
            r#"<w:u w:val="wave" w:color="0000FF"/><w:highlight w:val="green"/>"#
        ),
    );
    let styles = [
        defaults(""),
        r#"<w:style w:type="character" w:styleId="Marked"><w:name w:val="Marked"/><w:rPr><w:u w:val="single"/><w:highlight w:val="yellow"/></w:rPr></w:style>"#.to_owned(),
        r#"<w:style w:type="paragraph" w:styleId="Bright"><w:name w:val="Bright"/><w:rPr><w:u w:val="double"/><w:highlight w:val="red"/></w:rPr></w:style>"#.to_owned(),
    ]
    .concat();
    let marked = r#"<w:rStyle w:val="Marked"/>"#;
    let cyan = r#"<w:rStyle w:val="Marked"/><w:highlight w:val="cyan"/>"#;
    let cases = [
        // The paragraph style, the level, what is on the mark, and the label's highlight.
        ("", 0, marked, None),
        ("Bright", 0, "", None),
        ("Bright", 0, cyan, Some(Highlight::Cyan)),
        ("Bright", 1, cyan, Some(Highlight::Green)),
        ("Bright", 1, "", Some(Highlight::Green)),
    ];
    let body: String = cases
        .iter()
        .map(|(style, level, r_pr, _)| {
            paragraph(
                style,
                &format!(
                    r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr><w:rPr>{r_pr}</w:rPr>"#
                ),
            )
        })
        .collect();
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    for (place, (style, level, r_pr, highlight)) in cases.into_iter().enumerate() {
        let label = formats
            .list_label(paragraphs(&document)[place])
            .expect("a label");
        assert_eq!(label.highlight(), highlight, "{style} {level} {r_pr}");
        // The level's underline is the label's.
        let underline = match level {
            0 => (None, ColorValue::Auto),
            _ => (Some(UnderlineStyle::Wave), ColorValue::Rgb(0, 0, 255)),
        };
        assert_eq!(
            (label.underline(), label.underline_color()),
            underline,
            "{style} {level} {r_pr}"
        );
    }
}

#[test]
fn formats_a_list_label_as_the_mark_with_the_level_over_it() {
    // The label takes the paragraph mark's formatting with the level's run properties
    // over it; Word does not allow the level's w:rStyle, w:highlight and w:oMath there
    // (MS-OI29500 §17.9.24(a)), but draws its highlight
    // (word-rules/E-list-label-rstyle.docx, case 02, #308).
    let level = |ilvl: i64, r_pr: &str| {
        format!(
            r#"<w:lvl w:ilvl="{ilvl}"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:rPr>{r_pr}</w:rPr></w:lvl>"#
        )
    };
    let numbering = [
        format!(
            r#"<w:abstractNum w:abstractNumId="10">{}{}</w:abstractNum>"#,
            level(
                0,
                r#"<w:rStyle w:val="Emphasis"/><w:rFonts w:ascii="Symbol" w:hAnsi="Symbol" w:hint="default"/><w:b/><w:i w:val="0"/><w:highlight w:val="yellow"/><w:oMath/>"#
            ),
            level(1, ""),
        ),
        r#"<w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>"#.to_owned(),
        // An override's replacement level gives the label its own run properties.
        r#"<w:num w:numId="2"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:rPr><w:color w:val="00FF00"/></w:rPr></w:lvl></w:lvlOverride></w:num>"#.to_owned(),
    ]
    .concat();
    let styles = [
        defaults(""),
        r#"<w:style w:type="character" w:styleId="Emphasis"><w:name w:val="Emphasis"/><w:rPr><w:u w:val="single"/><w:caps/></w:rPr></w:style>"#.to_owned(),
    ]
    .concat();
    let item = |instance: i64, level: i64| {
        format!(
            r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{instance}"/></w:numPr><w:rPr><w:i/><w:color w:val="FF0000"/><w:sz w:val="28"/></w:rPr>"#
        )
    };
    let body = [
        paragraph("", &item(1, 0)),
        paragraph("", &item(1, 1)),
        paragraph("", &item(2, 0)),
        paragraph("", r#"<w:rPr><w:sz w:val="28"/></w:rPr>"#),
    ]
    .concat()
    .repeat(50);
    let document = build(&body, &styles, Some(&numbering));
    let mut formats = document.formats();
    let labels: Vec<_> = paragraphs(&document)
        .into_iter()
        .map(|paragraph| formats.list_label(paragraph))
        .collect();
    let red = ColorValue::Rgb(255, 0, 0);

    // Level 0: the level's font and bold, its "not italic" over the mark's italic; the
    // mark's size and colour; the level's highlight; no maths, and nothing of the
    // character style the level names.
    let first = labels[0].as_ref().unwrap();
    assert_eq!(first.fonts().ascii(), "Symbol");
    assert_eq!((first.bold(), first.italic()), (true, false));
    assert_eq!((first.size(), first.color()), (Pt(14.0), red));
    assert_eq!(first.highlight(), Some(Highlight::Yellow));
    assert!(!first.math());
    assert_eq!(
        (first.underline(), first.caps(), first.style()),
        (None, false, None)
    );
    // The paragraph's own mark is italic.
    assert!(formats.paragraph_mark(paragraphs(&document)[0]).italic());

    // Level 1 gives nothing: the label is formatted as the mark.
    let second = labels[1].as_ref().unwrap();
    assert_eq!(second, &formats.paragraph_mark(paragraphs(&document)[1]));

    // The replacement level of instance 2: its colour, nothing of the definition's level.
    let third = labels[2].as_ref().unwrap();
    assert_eq!(third.color(), ColorValue::Rgb(0, 255, 0));
    assert_eq!((third.bold(), third.italic()), (false, true));
    // The mark's font: Word's defaults, as these styles give no run properties.
    assert_eq!(third.fonts().ascii(), "Calibri");

    // Not a list item.
    assert_eq!(labels[3], None);
    // The same for every repetition.
    for (n, label) in labels.iter().enumerate() {
        assert_eq!(label, &labels[n % 4]);
    }
    // Each level was read once for 150 list items: two of the definition, and the
    // replacement in instance 2's override.
    assert_eq!(formats.work().level_layers, 2);
    assert_eq!(formats.work().replacements, 1);
}

#[test]
fn takes_the_last_paragraph_style_marked_default() {
    // #308: of several paragraph styles marked w:default, Word takes the last, even when
    // Normal is one of them (word-rules/E-default-paragraph-style-after-normal.docx), and
    // when neither is Normal (E-default-paragraph-style.docx).
    let default = |id: &str, p_pr: &str| {
        format!(
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="{id}"><w:name w:val="{id}"/><w:pPr>{p_pr}</w:pPr></w:style>"#
        )
    };
    let styles = [
        defaults(""),
        default("Normal", ""),
        style("paragraph", "Other", None, r#"<w:jc w:val="right"/>"#),
        default(
            "LaterDefault",
            r#"<w:spacing w:after="480"/><w:jc w:val="center"/>"#,
        ),
    ]
    .concat();
    let body = [paragraph("", ""), paragraph("Normal", "")].concat();
    let document = build(&body, &styles, None);
    let found: Vec<_> = formats(&document)
        .iter()
        .map(|format| {
            (
                format.style().map(str::to_owned),
                format.justification(),
                format.after_spacing(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                Some("LaterDefault".to_owned()),
                Justification::Center,
                Pt(24.0)
            ),
            (Some("Normal".to_owned()), Justification::Start, Pt(0.0)),
        ]
    );
    assert_eq!(
        document
            .styles()
            .default_style(StyleKind::Paragraph)
            .map(Style::id),
        Some("LaterDefault")
    );
    // Two default styles, neither of them Normal: the second.
    let styles = [
        defaults(""),
        default("First", r#"<w:jc w:val="right"/>"#),
        default("Second", r#"<w:jc w:val="center"/>"#),
    ]
    .concat();
    let document = build(&paragraph("", ""), &styles, None);
    assert_eq!(formats(&document)[0].justification(), Justification::Center);
}

#[test]
fn looks_for_the_default_style_among_the_styles_the_resolver_uses() {
    // From the review of #319: a default paragraph style past the first 4,093 styles is
    // taken neither by the resolver nor by Styles::default_style, so the two agree. With
    // Normal first, `fillers` character styles put the late default at index fillers + 1:
    // 4,092 is the last style used, 4,093 the first one left out.
    let default_with = |fillers: usize| {
        let many: String = (0..fillers)
            .map(|n| {
                format!(
                    r#"<w:style w:type="character" w:styleId="C{n}"><w:name w:val="C{n}"/></w:style>"#
                )
            })
            .collect();
        let styles = [
            defaults(""),
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#.to_owned(),
            many,
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Late"><w:name w:val="Late"/><w:pPr><w:jc w:val="center"/></w:pPr></w:style>"#.to_owned(),
        ]
        .concat();
        let document = build(&paragraph("", ""), &styles, None);
        let resolver = formats(&document)[0].style().map(str::to_owned);
        let styles = document
            .styles()
            .default_style(StyleKind::Paragraph)
            .map(|style| style.id().to_owned());
        assert_eq!(resolver, styles, "{fillers}");
        styles
    };
    assert_eq!(default_with(4091).as_deref(), Some("Late"));
    assert_eq!(default_with(4092).as_deref(), Some("Normal"));
    assert_eq!(default_with(4100).as_deref(), Some("Normal"));
}

#[test]
fn reads_a_negative_line_spacing_as_word_does() {
    // Word reads w:line with its sign, as [MS-DOC]'s LSPD keeps it: a negative auto or
    // atLeast value is exactly its size, a negative exact value at least its size
    // (word-rules/E-value-line-negative.docx, #693). The properties keep it as written.
    let spacing = |line: &str, rule: &str| {
        format!(r#"<w:p><w:pPr><w:spacing w:line="{line}" w:lineRule="{rule}"/></w:pPr></w:p>"#)
    };
    let body = [
        spacing("-240", "auto"),
        spacing("-480", "auto"),
        spacing("-480", "exact"),
        spacing("-480", "atLeast"),
        // Not negative: as written.
        spacing("360", "auto"),
        spacing("480", "exact"),
        spacing("0", "auto"),
        spacing("0", "exact"),
        spacing("0", "atLeast"),
    ]
    .concat();
    let document = build(&body, "", None);
    let in_effect: Vec<LineSpacing> = formats(&document)
        .iter()
        .map(ParagraphFormat::line_spacing)
        .collect();
    assert_eq!(
        in_effect,
        [
            LineSpacing::Exact(Pt(12.0)),
            LineSpacing::Exact(Pt(24.0)),
            LineSpacing::AtLeast(Pt(24.0)),
            LineSpacing::Exact(Pt(24.0)),
            LineSpacing::Multiple(1.5),
            LineSpacing::Exact(Pt(24.0)),
            LineSpacing::Multiple(0.0),
            LineSpacing::Exact(Pt(0.0)),
            LineSpacing::AtLeast(Pt(0.0)),
        ]
    );
    let written = paragraphs(&document)[2]
        .properties()
        .spacing()
        .unwrap()
        .line();
    assert_eq!(written, Some(LineSpacing::Exact(Pt(-24.0))));
}

#[test]
fn takes_a_space_of_minus_one_twip_over_the_style_as_none_as_word_does() {
    // Word keeps w:before and w:after of -1 and lets them override the 24 pt of the
    // paragraph's style; it lays them out as it does 0
    // (word-rules/E-value-spacing-minus-one.docx, #694).
    let styles = r#"<w:style w:type="paragraph" w:styleId="Spaced"><w:pPr><w:spacing w:before="480" w:after="480"/></w:pPr></w:style>"#;
    let spaced =
        |spacing: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="Spaced"/>{spacing}</w:pPr></w:p>"#);
    let body = [
        spaced(r#"<w:spacing w:before="-1"/>"#),
        spaced(r#"<w:spacing w:after="-1"/>"#),
        spaced(r#"<w:spacing w:before="-1" w:after="-1"/>"#),
        spaced(r#"<w:spacing w:before="-2pt" w:after="-0.5in"/>"#),
        spaced(""),
    ]
    .concat();
    let document = build(&body, styles, None);
    let in_effect: Vec<(f64, f64)> = formats(&document)
        .iter()
        .map(|format| (format.before_spacing().0, format.after_spacing().0))
        .collect();
    assert_eq!(
        in_effect,
        [
            (0.0, 24.0),
            (24.0, 0.0),
            (0.0, 0.0),
            (0.0, 0.0),
            (24.0, 24.0)
        ]
    );
    // The properties keep the values as written.
    let properties = paragraphs(&document)[2].properties();
    let spacing = properties.spacing().unwrap();
    assert_eq!(
        (spacing.before(), spacing.after()),
        (Some(Pt(-0.05)), Some(Pt(-0.05)))
    );
}
