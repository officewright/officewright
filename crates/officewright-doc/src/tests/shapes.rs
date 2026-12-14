//! Lines of drawings and of VML, and horizontal rules: their frames, direction, outline and
//! place, and the values their readers do not take.

use super::drawing::reported;
use super::*;

/// The namespaces of drawings and VML that the test documents do not declare.
const NAMESPACES: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word""#;

/// The `a:graphic` of a shape (`wps:wsp`) holding `shape`.
fn graphic(shape: &str) -> String {
    format!(
        r#"<a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp>{shape}</wps:wsp></a:graphicData></a:graphic>"#
    )
}

/// A run with a drawing in the line, 100 pt by `height` EMUs, of a shape holding `shape`.
fn inline(height: u32, shape: &str) -> String {
    format!(
        r#"<w:r><w:drawing {NAMESPACES}><wp:inline><wp:extent cx="1270000" cy="{height}"/><wp:docPr id="1" name="Line 1"/>{}</wp:inline></w:drawing></w:r>"#,
        graphic(shape)
    )
}

/// A run with a floating drawing, 50 by 20 pt, 10 pt right of the margin and 6 pt below
/// its paragraph, of a shape holding `shape`.
fn floating(shape: &str) -> String {
    format!(
        r#"<w:r><w:drawing {NAMESPACES}><wp:anchor simplePos="0" relativeHeight="7" behindDoc="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="margin"><wp:posOffset>127000</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>76200</wp:posOffset></wp:positionV><wp:extent cx="635000" cy="254000"/><wp:wrapTopAndBottom/><wp:docPr id="2" name="Line 2"/>{}</wp:anchor></w:drawing></w:r>"#,
        graphic(shape)
    )
}

/// The shape properties of a line of geometry `prst`, with this transform and line.
fn line_shape(prst: &str, xfrm: &str, line: &str) -> String {
    format!(
        r#"<wps:cNvCnPr/><wps:spPr>{xfrm}<a:prstGeom prst="{prst}"><a:avLst/></a:prstGeom>{line}</wps:spPr><wps:bodyPr/>"#
    )
}

/// A run with a VML drawing of `shapes`.
fn pict(shapes: &str) -> String {
    format!("<w:r><w:pict {NAMESPACES}>{shapes}</w:pict></w:r>")
}

/// The drawings and VML drawings of the body's runs, in order.
fn shown(document: &Document) -> Vec<RunContent<'_>> {
    super::format::paragraphs(document)
        .into_iter()
        .flat_map(|paragraph| paragraph.runs())
        .flat_map(|run| run.content())
        .filter(|item| matches!(item, RunContent::Drawing(_) | RunContent::VmlDrawing(_)))
        .collect()
}

/// The line of each drawing and VML drawing of the body, in order.
fn lines(document: &Document) -> Vec<Option<LineShape<'_>>> {
    shown(document)
        .into_iter()
        .map(|item| match item {
            RunContent::Drawing(drawing) => drawing.line(),
            RunContent::VmlDrawing(drawing) => drawing.line(),
            _ => None,
        })
        .collect()
}

/// The horizontal rule of each VML drawing of the body, in order.
fn rules(document: &Document) -> Vec<Option<HorizontalRule<'_>>> {
    shown(document)
        .into_iter()
        .filter_map(|item| match item {
            RunContent::VmlDrawing(drawing) => Some(drawing.horizontal_rule()),
            _ => None,
        })
        .collect()
}

#[test]
fn reads_the_lines_of_drawings() {
    let red = r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:prstDash val="dash"/><a:tailEnd type="triangle"/></a:ln>"#;
    let body = format!(
        "<w:p>{}{}{}{}{}{}</w:p>",
        inline(0, &line_shape("line", "", red)),
        floating(&line_shape(
            "straightConnector1",
            r#"<a:xfrm rot="5400000" flipV="1"><a:off x="0" y="0"/><a:ext cx="635000" cy="254000"/></a:xfrm>"#,
            r#"<a:ln w="6350"><a:solidFill><a:srgbClr val="000000"/></a:solidFill><a:headEnd type="none"/></a:ln>"#
        )),
        // Mirrored both ways it falls again.
        inline(
            127000,
            &line_shape(
                "line",
                r#"<a:xfrm flipH="1" flipV="1"/>"#,
                "<a:ln><a:noFill/></a:ln>"
            )
        ),
        // A rectangle, and a line that holds text, which is a text box, are no lines.
        inline(0, &line_shape("rect", "", "")),
        inline(
            0,
            r#"<wps:spPr><a:prstGeom prst="line"/></wps:spPr><wps:txbx><w:txbxContent><w:p/></w:txbxContent></wps:txbx><wps:bodyPr/>"#
        ),
        inline(0, &line_shape("line", r#"<a:xfrm flipH="1"/>"#, "")),
    );
    let document = open(&body);
    let lines = lines(&document);
    assert_eq!(lines.len(), 6);
    assert!(lines[3].is_none() && lines[4].is_none());

    let first = lines[0].unwrap();
    assert_eq!(
        (first.width(), first.height()),
        (Some(Pt(100.0)), Some(Pt(0.0)))
    );
    assert!(!first.rises() && first.anchor().is_none());
    assert_eq!(first.rotation(), 0.0);
    let outline = first.outline().unwrap();
    assert_eq!(
        (outline.width(), outline.color(), outline.dash()),
        (Pt(1.0), Some((0xFF, 0, 0)), LineDash::Dash)
    );
    assert!(first.has_arrowheads());
    assert!(!first.is_hidden());

    let second = lines[1].unwrap();
    assert_eq!(
        (second.width(), second.height()),
        (Some(Pt(50.0)), Some(Pt(20.0)))
    );
    assert!(second.rises());
    assert_eq!(second.rotation(), 90.0);
    assert!(!second.has_arrowheads());
    let anchor = second.anchor().unwrap();
    assert_eq!(
        (
            anchor.horizontal_reference(),
            anchor.horizontal_offset(),
            anchor.vertical_reference(),
            anchor.vertical_offset(),
            anchor.wrap(),
            anchor.behind_text(),
        ),
        (
            Some(HorizontalReference::Margin),
            Some(Pt(10.0)),
            Some(VerticalReference::Paragraph),
            Some(Pt(6.0)),
            Some(WrapKind::TopAndBottom),
            true
        )
    );
    assert_eq!(second.outline().unwrap().width(), Pt(0.5));

    let third = lines[2].unwrap();
    assert!(!third.rises());
    assert_eq!(third.height(), Some(Pt(10.0)));
    // A line of no fill draws nothing; one without a:ln and a style none either.
    assert!(third.outline().is_none());
    assert!(lines[5].unwrap().rises());
    assert!(lines[5].unwrap().outline().is_none());
    assert_eq!(reported(&document), Vec::<String>::new());
}

#[test]
fn reads_the_lines_of_vml() {
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}</w:p>",
        // In the line: placed from its character and the top of its line.
        pict(
            r#"<v:line from="0,6pt" to="432pt,6pt" strokeweight="1pt"><v:stroke dashstyle="dash" endarrow="block"/></v:line>"#
        ),
        // Floating, its ends up and to the left of each other: it rises.
        pict(
            r##"<v:line style="position:absolute;left:10pt;margin-left:2pt;top:5pt;z-index:-5;mso-position-horizontal-relative:page;mso-position-vertical-relative:margin" from="100pt,50pt" to="20pt,80pt" strokecolor="#00ff00"><w10:wrap type="square"/></v:line>"##
        ),
        // Aligned, its offset is not used.
        pict(
            r#"<v:line style="position:absolute;rotation:45;mso-position-horizontal:center;mso-position-vertical:bottom" from="0,0" to="1in,1in" stroked="f"/>"#
        ),
        // Hidden; in a group; without its end.
        pict(r#"<v:line style="visibility:hidden" from="0,0" to="10pt,0"/>"#),
        pict(
            r#"<v:group style="width:10pt;height:10pt"><v:line from="0,0" to="10pt,0"/></v:group>"#
        ),
        pict(r#"<v:line from="5pt,5pt"/>"#),
        // A shape type and a rectangle come before it.
        pict(
            r#"<v:shapetype id="t"/><v:rect style="width:1pt;height:1pt"/><v:line from="0,0" to="0,2cm"><v:stroke startarrow="none" endarrow="none"/></v:line>"#
        ),
    );
    let document = open(&body);
    let lines = lines(&document);
    assert_eq!(lines.len(), 7);

    let inline = lines[0].unwrap();
    assert_eq!(
        (inline.width(), inline.height()),
        (Some(Pt(432.0)), Some(Pt(0.0)))
    );
    assert!(!inline.rises() && inline.has_arrowheads());
    let anchor = inline.anchor().unwrap();
    assert_eq!(
        (
            anchor.horizontal_reference(),
            anchor.horizontal_offset(),
            anchor.vertical_reference(),
            anchor.vertical_offset(),
            anchor.wrap(),
            anchor.behind_text(),
        ),
        (
            Some(HorizontalReference::Character),
            Some(Pt(0.0)),
            Some(VerticalReference::Line),
            Some(Pt(0.0)),
            None,
            false
        )
    );
    let outline = inline.outline().unwrap();
    assert_eq!(
        (outline.width(), outline.color(), outline.dash()),
        (Pt(1.0), Some((0, 0, 0)), LineDash::Dash)
    );

    let floating = lines[1].unwrap();
    assert_eq!(
        (floating.width(), floating.height()),
        (Some(Pt(80.0)), Some(Pt(30.0)))
    );
    assert!(floating.rises() && !floating.has_arrowheads());
    let anchor = floating.anchor().unwrap();
    assert_eq!(
        (
            anchor.horizontal_reference(),
            anchor.horizontal_offset(),
            anchor.vertical_reference(),
            anchor.vertical_offset(),
            anchor.wrap(),
            anchor.behind_text(),
        ),
        (
            Some(HorizontalReference::Page),
            Some(Pt(32.0)),
            Some(VerticalReference::Margin),
            Some(Pt(55.0)),
            Some(WrapKind::Square),
            true
        )
    );
    // VML's default line is black and 0.75 pt; this one is green.
    let outline = floating.outline().unwrap();
    assert_eq!(
        (outline.width(), outline.color()),
        (Pt(0.75), Some((0, 0xFF, 0)))
    );

    let aligned = lines[2].unwrap();
    let anchor = aligned.anchor().unwrap();
    assert_eq!(
        (anchor.horizontal_align(), anchor.horizontal_offset()),
        (Some(AnchorHorizontalAlign::Center), None)
    );
    assert_eq!(
        (anchor.vertical_align(), anchor.vertical_offset()),
        (Some(AnchorVerticalAlign::Bottom), None)
    );
    assert_eq!(aligned.rotation(), 45.0);
    assert!(aligned.outline().is_none());
    assert!(!aligned.rises());

    assert!(lines[3].unwrap().is_hidden());
    assert!(lines[4].is_none());
    let endless = lines[5].unwrap();
    assert_eq!(
        (endless.width(), endless.height(), endless.anchor()),
        (None, None, None)
    );
    let last = lines[6].unwrap();
    assert_eq!(
        last.height().map(|height| (height.0 * 1000.0).round()),
        Some(56693.0)
    );
    assert!(!last.has_arrowheads());
    assert_eq!(reported(&document), Vec::<String>::new());
}

#[test]
fn reads_horizontal_rules() {
    let body = format!(
        "<w:p>{}{}{}{}{}</w:p>",
        pict(
            r##"<v:rect id="r1" style="width:0;height:1.5pt" o:hralign="center" o:hrstd="t" o:hr="t" fillcolor="#a0a0a0" stroked="f"/>"##
        ),
        pict(
            r##"<v:rect style="width:225.65pt;height:1.5pt" o:hrpct="500" o:hralign="right" o:hr="t" fillcolor="#a0a0a0" stroked="f"/>"##
        ),
        pict(
            r##"<v:rect style="width:451.3pt;height:9pt" o:hrnoshade="t" o:hr="true" filled="f"/>"##
        ),
        pict(r#"<v:rect style="height:2pt;visibility:hidden" o:hr="t" o:hrpct="5000"/>"#),
        // A rectangle that is not a rule, and a rule switched off.
        pict(r#"<v:rect style="width:10pt;height:10pt"/><v:rect style="width:10pt" o:hr="f"/>"#),
    );
    let document = open(&body);
    let rules = rules(&document);
    assert_eq!(rules.len(), 5);
    assert!(rules[4].is_none());
    let found: Vec<_> = rules[..4]
        .iter()
        .map(|rule| {
            let rule = rule.unwrap();
            (
                rule.width(),
                rule.height(),
                rule.share(),
                rule.align(),
                rule.is_shaded(),
                rule.fill().and_then(|fill| fill.color()),
                rule.is_hidden(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                None,
                Some(Pt(1.5)),
                None,
                AnchorHorizontalAlign::Center,
                true,
                Some((0xA0, 0xA0, 0xA0)),
                false
            ),
            (
                Some(Pt(225.65)),
                Some(Pt(1.5)),
                Some(0.5),
                AnchorHorizontalAlign::Right,
                true,
                Some((0xA0, 0xA0, 0xA0)),
                false
            ),
            (
                Some(Pt(451.3)),
                Some(Pt(9.0)),
                None,
                AnchorHorizontalAlign::Left,
                false,
                None,
                false
            ),
            // A share beyond all of the text's width is all of it.
            (
                None,
                Some(Pt(2.0)),
                Some(1.0),
                AnchorHorizontalAlign::Left,
                true,
                Some((0xFF, 0xFF, 0xFF)),
                true
            ),
        ]
    );
    assert_eq!(reported(&document), Vec::<String>::new());
}

#[test]
fn reports_each_value_of_a_line_or_rule_that_its_readers_do_not_take() {
    // #243: a value the readers refuse is read as not written, and reported as the
    // document opens, once.
    let body = format!(
        "<w:p>{}{}{}{}</w:p>",
        inline(
            0,
            &line_shape(
                "line",
                r#"<a:xfrm rot="quarter" flipH="yes" flipV="1"/>"#,
                r#"<a:ln w="thin"/>"#
            )
        ),
        pict(
            r#"<v:line style="position:absolute;left:x;rotation:90deg" from="1pt" to="10pt,2em" strokeweight="-1pt"/>"#
        ),
        pict(r#"<v:line style="z-index:back" from="0,0" to="1pt,1pt"/>"#),
        pict(
            r#"<v:rect style="width:-1pt;height:x" o:hr="t" o:hrpct="half" o:hralign="middle" o:hrnoshade="maybe" fillcolor="nocolour"/>"#
        ),
    );
    let document = open(&body);
    assert_eq!(
        reported(&document),
        [
            r#"a:xfrm flipH="yes" is not valid; it is ignored"#,
            r#"a:xfrm rot="quarter" is not valid; it is ignored"#,
            r#"a:ln w="thin" is not valid; it is ignored"#,
            r#"v:line from="1pt" is not valid; it is ignored"#,
            r#"v:line to="10pt,2em" is not valid; it is ignored"#,
            r#"v:line style="left:x" is not valid; it is ignored"#,
            r#"v:line style="rotation:90deg" is not valid; it is ignored"#,
            r#"v:line strokeweight="-1pt" is not valid; it is ignored"#,
            r#"v:line style="z-index:back" is not valid; it is ignored"#,
            r#"v:rect style="width:-1pt" is not valid; it is ignored"#,
            r#"v:rect style="height:x" is not valid; it is ignored"#,
            r#"v:rect o:hrpct="half" is not valid; it is ignored"#,
            r#"v:rect o:hralign="middle" is not valid; it is ignored"#,
            r#"v:rect o:hrnoshade="maybe" is not valid; it is ignored"#,
            r#"v:rect fillcolor="nocolour" is not valid; it is ignored"#,
        ]
    );
}

#[test]
fn a_vml_line_without_from_starts_at_its_origin_and_a_negative_z_index_puts_it_behind() {
    let body = format!(
        "<w:p>{}{}</w:p>",
        pict(r#"<v:line to="30pt,10pt" style="z-index:-2"/>"#),
        pict(r#"<v:line from="5pt,0" to="30pt,10pt" style="z-index:2"/>"#),
    );
    let document = open(&body);
    let lines = lines(&document);
    let behind = lines[0].unwrap();
    // From 0,0 where it writes no from (ECMA-376 Part 4, §19.1.2.12).
    assert_eq!(
        (behind.width(), behind.height()),
        (Some(Pt(30.0)), Some(Pt(10.0)))
    );
    assert!(behind.anchor().unwrap().behind_text());
    let front = lines[1].unwrap();
    assert_eq!(front.width(), Some(Pt(25.0)));
    assert!(!front.anchor().unwrap().behind_text());
}
