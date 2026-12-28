//! Text boxes in the translation into the layout IR: their frame and place, their insets,
//! anchoring, fill and outline, and what they have that the IR does not hold.

use officewright_core::Color;
use officewright_layout::ReportEntry;
use officewright_layout::ir;

use super::layout::{paragraphs, translate};
use super::text_box::p;
use super::*;

/// The namespaces of drawings and VML that the test documents do not declare.
const NAMESPACES: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word""#;

/// The `a:graphic` of a shape (`wps:wsp`) holding `shape`.
fn graphic(shape: &str) -> String {
    format!(
        r#"<a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp>{shape}</wps:wsp></a:graphicData></a:graphic>"#
    )
}

/// A run with a drawing in the line, 100 by 50 pt, whose effects reach 1 pt to the left,
/// of a shape holding `shape`.
pub(super) fn inline(shape: &str) -> String {
    format!(
        r#"<w:r><w:drawing {NAMESPACES}><wp:inline><wp:extent cx="1270000" cy="635000"/><wp:effectExtent l="12700" t="0" r="0" b="0"/><wp:docPr id="1" name="Text Box 1"/>{}</wp:inline></w:drawing></w:r>"#,
        graphic(shape)
    )
}

/// A run with a floating drawing, 100 by 50 pt, 10 pt from the page's left edge and 20 pt
/// below its paragraph, of a shape holding `shape`.
pub(super) fn floating(shape: &str) -> String {
    format!(
        r#"<w:r><w:drawing {NAMESPACES}><wp:anchor simplePos="0" relativeHeight="5" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>127000</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>254000</wp:posOffset></wp:positionV><wp:extent cx="1270000" cy="635000"/><wp:wrapNone/><wp:docPr id="2" name="Text Box 2"/>{}</wp:anchor></w:drawing></w:r>"#,
        graphic(shape)
    )
}

/// The parts of a shape that is a text box: these shape properties, the content of these
/// blocks, and these attributes of `wps:bodyPr`.
pub(super) fn shape(properties: &str, blocks: &str, body: &str) -> String {
    format!(
        "<wps:spPr>{properties}</wps:spPr><wps:txbx><w:txbxContent>{blocks}</w:txbxContent></wps:txbx><wps:bodyPr {body}/>"
    )
}

/// A run with a VML drawing of `shapes`.
fn pict(shapes: &str) -> String {
    format!("<w:r><w:pict {NAMESPACES}>{shapes}</w:pict></w:r>")
}

/// The text box an inline shows.
fn text_box(inline: &ir::Inline) -> &ir::TextBox {
    let content = match inline {
        ir::Inline::Object(object) => object.content(),
        ir::Inline::Anchored(object) => object.content(),
        other => panic!("not an object: {other:?}"),
    };
    match content {
        ir::ObjectContent::TextBox(text_box) => text_box,
        other => panic!("not a text box: {other:?}"),
    }
}

/// The text of each paragraph of blocks.
fn texts(blocks: &[ir::Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| match block {
            ir::Block::Paragraph(paragraph) => paragraph
                .inlines()
                .iter()
                .filter_map(|inline| match inline {
                    ir::Inline::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
            other => panic!("not a paragraph: {other:?}"),
        })
        .collect()
}

/// What a translation left out, each with its place.
fn listed(translation: &Translation) -> Vec<String> {
    translation
        .left_out()
        .iter()
        .map(ReportEntry::to_string)
        .collect()
}

fn insets(left: f64, top: f64, right: f64, bottom: f64) -> ir::Insets {
    ir::Insets::default()
        .with_left(Pt(left))
        .with_top(Pt(top))
        .with_right(Pt(right))
        .with_bottom(Pt(bottom))
}

fn line(style: ir::BorderStyle, width: f64, color: Color) -> ir::Border {
    ir::Border::default()
        .with_style(style)
        .with_width(Pt(width))
        .with_color(ir::ColorValue::Rgb(color))
}

#[test]
fn translates_text_boxes_with_their_frame_insets_anchoring_fill_and_outline() {
    let red = r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#;
    let blue_dashes = r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="0000FF"/></a:solidFill><a:prstDash val="dash"/></a:ln>"#;
    let body = format!(
        "<w:p>{}{}{}{}</w:p>",
        inline(&shape(
            &format!(r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{red}{blue_dashes}"#),
            &p("Inline"),
            r#"lIns="12700" tIns="25400" rIns="38100" bIns="50800" anchor="ctr""#,
        )),
        floating(&shape(
            "<a:noFill/><a:ln><a:noFill/></a:ln>",
            &format!("{}{}", p("Floating"), p("Twice")),
            r#"anchor="b""#,
        )),
        pict(&format!(
            r##"<v:shape style="width:20pt;height:10pt" fillcolor="#00ff00" strokecolor="red" strokeweight="2pt"><v:textbox inset="1pt,2pt,3pt,4pt" style="v-text-anchor:bottom"><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape>"##,
            p("VML")
        )),
        pict(&format!(
            r#"<v:rect style="position:absolute;margin-left:30pt;margin-top:40pt;width:50pt;height:60pt;z-index:7;mso-position-horizontal-relative:page;mso-position-vertical-relative:page"><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:rect>"#,
            p("Floating VML")
        )),
    );
    let translation = translate(&open(&body));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        listed(&translation)
    );
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), 4);

    let ir::Inline::Object(object) = &inlines[0] else {
        panic!("a text box in the line");
    };
    assert_eq!(object.size(), ir::Size::new(Pt(100.0), Pt(50.0)));
    assert_eq!(object.effect_extent(), insets(1.0, 0.0, 0.0, 0.0));
    assert!(!object.raised_by_space_before());
    let boxed = text_box(&inlines[0]);
    assert_eq!(texts(boxed.blocks()), ["Inline"]);
    // The text starts inside the line: the insets count from its inner edge, half the
    // 1 pt line within the frame.
    assert_eq!(boxed.insets(), insets(1.5, 2.5, 3.5, 4.5));
    assert_eq!(boxed.anchor(), ir::TextBoxAnchor::Center);
    assert_eq!(boxed.fill(), Some(Color::rgb(255, 0, 0)));
    assert_eq!(
        boxed.outline(),
        Some(line(ir::BorderStyle::Dashed, 1.0, Color::rgb(0, 0, 255)))
    );

    let ir::Inline::Anchored(floating) = &inlines[1] else {
        panic!("a floating text box");
    };
    assert_eq!(floating.size(), ir::Size::new(Pt(100.0), Pt(50.0)));
    assert_eq!(
        (floating.horizontal(), floating.vertical()),
        (
            ir::HorizontalAnchor::default()
                .with_relative_to(ir::HorizontalReference::Page)
                .with_placement(ir::HorizontalPlacement::Offset(Pt(10.0))),
            ir::VerticalAnchor::default()
                .with_relative_to(ir::VerticalReference::Paragraph)
                .with_placement(ir::VerticalPlacement::Offset(Pt(20.0)))
        )
    );
    assert_eq!(floating.z_order(), 5);
    let boxed = text_box(&inlines[1]);
    assert_eq!(texts(boxed.blocks()), ["Floating", "Twice"]);
    // DrawingML's insets where the document writes none.
    assert_eq!(boxed.insets(), insets(7.2, 3.6, 7.2, 3.6));
    assert_eq!(boxed.anchor(), ir::TextBoxAnchor::Bottom);
    assert_eq!((boxed.fill(), boxed.outline()), (None, None));

    let ir::Inline::Object(object) = &inlines[2] else {
        panic!("a VML text box in the line");
    };
    assert_eq!(object.size(), ir::Size::new(Pt(20.0), Pt(10.0)));
    // In the line, a VML text box takes room below and right of its frame, and is drawn
    // above its paragraph's space before, as Word's render of E-textbox-vml-inline shows
    // (#521).
    assert_eq!(object.effect_extent(), insets(0.0, 0.0, 1.6, 1.5));
    assert!(object.raised_by_space_before());
    let boxed = text_box(&inlines[2]);
    assert_eq!(texts(boxed.blocks()), ["VML"]);
    // Half the 2 pt line, as in DrawingML.
    assert_eq!(boxed.insets(), insets(2.0, 3.0, 4.0, 5.0));
    assert_eq!(boxed.anchor(), ir::TextBoxAnchor::Bottom);
    assert_eq!(boxed.fill(), Some(Color::rgb(0, 255, 0)));
    assert_eq!(
        boxed.outline(),
        Some(line(ir::BorderStyle::Single, 2.0, Color::rgb(255, 0, 0)))
    );

    let ir::Inline::Anchored(floating) = &inlines[3] else {
        panic!("a floating VML text box");
    };
    assert_eq!(floating.size(), ir::Size::new(Pt(50.0), Pt(60.0)));
    assert_eq!(
        (floating.horizontal(), floating.vertical()),
        (
            ir::HorizontalAnchor::default()
                .with_relative_to(ir::HorizontalReference::Page)
                .with_placement(ir::HorizontalPlacement::Offset(Pt(30.0))),
            ir::VerticalAnchor::default()
                .with_relative_to(ir::VerticalReference::Page)
                .with_placement(ir::VerticalPlacement::Offset(Pt(40.0)))
        )
    );
    assert_eq!(floating.z_order(), 7);
    // Floating, it takes no more room than its frame.
    assert_eq!(floating.effect_extent(), ir::Insets::default());
    let boxed = text_box(&inlines[3]);
    assert_eq!(texts(boxed.blocks()), ["Floating VML"]);
    assert_eq!(boxed.insets(), insets(7.575, 3.975, 7.575, 3.975));
    assert_eq!(boxed.anchor(), ir::TextBoxAnchor::Top);
    // VML's defaults: filled white, and a black line of 0.75 pt.
    assert_eq!(boxed.fill(), Some(Color::WHITE));
    assert_eq!(
        boxed.outline(),
        Some(line(ir::BorderStyle::Single, 0.75, Color::BLACK))
    );
}

/// How the frame of each text box in the line of the first paragraph is fitted.
fn fits(translation: &Translation) -> Vec<ir::TextBoxFit> {
    paragraphs(translation)[0]
        .inlines()
        .iter()
        .map(|inline| text_box(inline).fit())
        .collect()
}

/// A box in DrawingML with this content, and these attributes and children of its
/// `wps:bodyPr`.
fn boxed(content: &str, attributes: &str, fit: &str) -> String {
    inline(&format!(
        "<wps:spPr/><wps:txbx><w:txbxContent>{content}</w:txbxContent></wps:txbx><wps:bodyPr {attributes}>{fit}</wps:bodyPr>"
    ))
}

#[test]
fn fits_the_frame_of_a_text_box_to_its_text_where_the_document_asks_for_it() {
    // In DrawingML as an element of `wps:bodyPr` (§21.1.2.1.4), in VML in the style of the
    // `v:textbox`. A shrunk text (`a:normAutofit`) leaves the frame as it is.
    let drawing = |fit: &str| boxed(&p("x"), "", fit);
    let vml = |style: &str| {
        pict(&format!(
            r#"<v:rect style="width:100pt;height:50pt"><v:textbox style="{style}"><w:txbxContent>{}</w:txbxContent></v:textbox></v:rect>"#,
            p("x")
        ))
    };
    let cases = [
        (drawing("<a:spAutoFit/>"), ir::TextBoxFit::ToText),
        (drawing("<a:noAutofit/>"), ir::TextBoxFit::Cut),
        (drawing("<a:normAutofit/>"), ir::TextBoxFit::Cut),
        (drawing(""), ir::TextBoxFit::Cut),
        (vml("mso-fit-shape-to-text:t"), ir::TextBoxFit::ToText),
        (vml("mso-fit-shape-to-text:f"), ir::TextBoxFit::Cut),
        (vml(""), ir::TextBoxFit::Cut),
    ];
    let body: String = cases.iter().map(|(run, _)| run.as_str()).collect();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        listed(&translation)
    );
    let expected: Vec<ir::TextBoxFit> = cases.iter().map(|&(_, fit)| fit).collect();
    assert_eq!(fits(&translation), expected);
}

#[test]
fn a_box_whose_text_is_not_laid_out_as_word_does_keeps_its_height_and_all_its_text() {
    // Each twice, since what a box has is listed once per document, and fitted to its text
    // and not. In a shape other than a rectangle Word cuts its text off too.
    let shaped = |fit: &str| {
        inline(&format!(
            r#"<wps:spPr><a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom></wps:spPr><wps:txbx><w:txbxContent>{}</w:txbxContent></wps:txbx><wps:bodyPr>{fit}</wps:bodyPr>"#,
            p("x")
        ))
    };
    let chained = |fit: &str| {
        inline(&format!(
            r#"<wps:spPr/><wps:txbx id="1"><w:txbxContent>{}</w:txbxContent></wps:txbx><wps:bodyPr>{fit}</wps:bodyPr>"#,
            p("x")
        ))
    };
    let fit = "<a:spAutoFit/>";
    let with = |attributes: &'static str| move |fit: &str| boxed(&p("x"), attributes, fit);
    let (runs_on, cut) = (ir::TextBoxFit::RunsOn, ir::TextBoxFit::Cut);
    type Box<'a> = &'a dyn Fn(&str) -> String;
    let cases: [(&str, Box<'_>, ir::TextBoxFit); 5] = [
        ("vertical text", &with(r#"vert="vert270""#), runs_on),
        ("columns", &with(r#"numCol="2""#), runs_on),
        ("WordArt", &with(r#"fromWordArt="1""#), runs_on),
        ("a chain", &chained, runs_on),
        ("an ellipse", &shaped, cut),
    ];
    for (name, run, unfitted) in cases {
        let body = [run(fit), run(""), run(fit), run("")].concat();
        let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
        assert_eq!(
            fits(&translation),
            [runs_on, unfitted, runs_on, unfitted],
            "{name}"
        );
    }
}

#[test]
fn the_text_of_a_text_box_wraps_unless_the_document_says_it_does_not() {
    // In DrawingML as `wrap` of `wps:bodyPr` (§21.1.2.1.1), in VML in the style of the shape,
    // as Word writes it, or else of the `v:textbox`. A value that is missing or none of the
    // two leaves the text wrapped.
    const ENTRY: &str = "the text of a text box that does not wrap it (wps:bodyPr wrap=\"none\", or mso-wrap-style:none in VML) is drawn on one line past the sides of the box, whose frame is as wide as written, here and wherever else the document has one";
    let drawing = |attributes: &str| boxed(&p("x"), attributes, "");
    let fitted = |attributes: &str| boxed(&p("x"), attributes, "<a:spAutoFit/>");
    let vml = |shape: &str, text_box: &str| {
        pict(&format!(
            r#"<v:rect style="width:100pt;height:50pt;{shape}"><v:textbox style="{text_box}"><w:txbxContent>{}</w:txbxContent></v:textbox></v:rect>"#,
            p("x")
        ))
    };
    let (cut, to_text, runs_on) = (
        ir::TextBoxFit::Cut,
        ir::TextBoxFit::ToText,
        ir::TextBoxFit::RunsOn,
    );
    let cases = [
        (drawing(""), true, cut),
        (drawing(r#"wrap="square""#), true, cut),
        (drawing(r#"wrap="""#), true, cut),
        (drawing(r#"wrap="NONE""#), true, cut),
        (drawing(r#"wrap="tight""#), true, cut),
        (drawing(r#"wrap="none""#), false, cut),
        (fitted(r#"wrap="square""#), true, to_text),
        (fitted(r#"wrap="none""#), false, to_text),
        (vml("", ""), true, cut),
        (vml("mso-wrap-style:square", ""), true, cut),
        (vml("mso-wrap-style:none", ""), false, cut),
        (vml("", "mso-wrap-style:none"), false, cut),
        (
            vml("mso-wrap-style:square", "mso-wrap-style:none"),
            true,
            cut,
        ),
        (
            vml("mso-wrap-style:none", "mso-wrap-style:square"),
            false,
            cut,
        ),
        (
            vml("mso-wrap-style:tight", "mso-wrap-style:none"),
            false,
            cut,
        ),
        (
            vml("mso-wrap-style:none", "mso-fit-shape-to-text:t"),
            false,
            to_text,
        ),
        // Text that is laid out in another way than Word's keeps the height written, and what
        // is vertical in Word wraps, since it is drawn across.
        (drawing(r#"wrap="none" numCol="2""#), false, runs_on),
        (drawing(r#"wrap="none" fromWordArt="1""#), false, runs_on),
        (drawing(r#"wrap="none" vert="vert270""#), true, runs_on),
        (
            vml("mso-wrap-style:none", "layout-flow:vertical"),
            true,
            runs_on,
        ),
    ];
    for (run, wraps, fit) in cases {
        // Twice, since what a box has is listed once per document.
        let translation = translate(&open(&format!("<w:p>{run}{run}</w:p>")));
        for inline in paragraphs(&translation)[0].inlines() {
            let text_box = text_box(inline);
            assert_eq!(
                (text_box.wraps_text(), text_box.fit()),
                (wraps, fit),
                "{run}"
            );
        }
        let entries = translation.left_out().iter();
        let named = entries.filter(|entry| entry.message() == ENTRY).count();
        assert_eq!(
            named,
            usize::from(!wraps),
            "{run}: {:?}",
            listed(&translation)
        );
    }
}

#[test]
fn a_text_box_that_lacks_text_or_keeps_paragraphs_apart_is_not_fitted_nor_cut_for_it() {
    let fitted = |content: &str| boxed(content, "", "<a:spAutoFit/>");
    let shape = pict(r#"<v:oval style="width:80pt;height:40pt"/>"#);
    let mark = |inside: &str| {
        format!("<w:p><w:pPr><w:rPr>{inside}</w:rPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>")
    };
    let deleted = mark(r#"<w:del w:id="1" w:author="a"/>"#);
    let (to_text, runs_on) = (ir::TextBoxFit::ToText, ir::TextBoxFit::RunsOn);
    // A shape left out, and a paragraph Word joins to the next, both again once listed. The
    // mark of a box's last paragraph has nothing after it to be joined to.
    let cases = [
        (p("x"), to_text),
        (format!("<w:p>{shape}</w:p>"), runs_on),
        (p("y"), to_text),
        (format!("<w:p>{shape}</w:p>"), runs_on),
        (format!("{deleted}{}", p("z")), runs_on),
        (format!("{deleted}{}", p("z")), runs_on),
        (deleted.clone(), to_text),
    ];
    let body: String = cases.iter().map(|(content, _)| fitted(content)).collect();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    let expected: Vec<ir::TextBoxFit> = cases.iter().map(|&(_, fit)| fit).collect();
    assert_eq!(fits(&translation), expected, "{:?}", listed(&translation));
    // Paragraphs that Word joins make fewer lines than ours in a box of a written height too:
    // those whose mark is deleted, or hidden while their text shows, before another paragraph.
    // What is left out makes no more lines than Word has.
    let cut = ir::TextBoxFit::Cut;
    let hidden = mark("<w:vanish/>");
    let unseen = "<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr></w:p>";
    let table = "<w:tbl><w:tblGrid><w:gridCol w:w=\"900\"/></w:tblGrid><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>";
    let cases = [
        (p("x"), to_text, cut),
        (format!("{deleted}{}", p("z")), runs_on, runs_on),
        (format!("{hidden}{}", p("z")), runs_on, runs_on),
        (deleted.clone(), to_text, cut),
        (hidden.clone(), to_text, cut),
        (format!("{unseen}{}", p("z")), to_text, cut),
        (format!("{deleted}{table}{}", p("z")), to_text, cut),
        (format!("<w:p>{shape}</w:p>"), runs_on, cut),
    ];
    let body: String = cases
        .iter()
        .flat_map(|(content, ..)| [fitted(content), boxed(content, "", "")])
        .collect();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    let expected: Vec<ir::TextBoxFit> = cases
        .iter()
        .flat_map(|&(_, fitted, written)| [fitted, written])
        .collect();
    assert_eq!(fits(&translation), expected, "{:?}", listed(&translation));
    // Past the most entries the list keeps, what is left out counts all the same.
    let many = format!(
        "<w:r>{}</w:r>",
        "<w:sym w:font=\"Wingdings\" w:char=\"1F600\"/>".repeat(1100)
    );
    let body = format!(
        "<w:p>{}{many}</w:p>",
        fitted(&format!("<w:p>{shape}</w:p>"))
    );
    let full = format!("<w:p>{many}</w:p>{body}");
    let translation = translate(&open(&full));
    let paragraph = paragraphs(&translation)[1];
    assert_eq!(text_box(&paragraph.inlines()[0]).fit(), runs_on);
}

#[test]
fn translates_the_dashes_and_compound_lines_of_a_text_box_s_outline() {
    // A line with these attributes of `a:ln`, and these dashes after its fill.
    let outline = |attributes: &str, dashes: &str| {
        inline(&shape(
            &format!(
                r#"<a:ln w="25400" {attributes}><a:solidFill><a:srgbClr val="000000"/></a:solidFill>{dashes}</a:ln>"#
            ),
            &p("x"),
            "",
        ))
    };
    let dash = |name: &str| format!(r#"<a:prstDash val="{name}"/>"#);
    let cases = [
        (outline("", ""), ir::BorderStyle::Single),
        (outline("", &dash("solid")), ir::BorderStyle::Single),
        (outline("", &dash("sysDot")), ir::BorderStyle::Dotted),
        (outline("", &dash("dot")), ir::BorderStyle::Dotted),
        (outline("", &dash("lgDash")), ir::BorderStyle::Dashed),
        (outline("", &dash("sysDash")), ir::BorderStyle::Dashed),
        (outline("", &dash("dashDot")), ir::BorderStyle::DotDash),
        (outline("", &dash("sysDashDot")), ir::BorderStyle::DotDash),
        (
            outline("", &dash("lgDashDotDot")),
            ir::BorderStyle::DotDotDash,
        ),
        (
            outline("", &dash("sysDashDotDot")),
            ir::BorderStyle::DotDotDash,
        ),
        (outline(r#"cmpd="sng""#, ""), ir::BorderStyle::Single),
        (outline(r#"cmpd="dbl""#, ""), ir::BorderStyle::Double),
        (
            outline(r#"cmpd="thickThin""#, ""),
            ir::BorderStyle::ThickThinSmallGap,
        ),
        (
            outline(r#"cmpd="thinThick""#, ""),
            ir::BorderStyle::ThinThickSmallGap,
        ),
        // DrawingML's triple line is thin, thick and thin.
        (
            outline(r#"cmpd="tri""#, ""),
            ir::BorderStyle::ThinThickThinSmallGap,
        ),
        (
            outline(r#"cmpd="dbl""#, &dash("solid")),
            ir::BorderStyle::Double,
        ),
    ];
    let body: String = cases.iter().map(|(run, _)| run.as_str()).collect();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        listed(&translation)
    );
    let outlines: Vec<ir::Border> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| text_box(inline).outline().unwrap())
        .collect();
    let expected: Vec<ir::Border> = cases
        .iter()
        .map(|(_, style)| line(*style, 2.0, Color::BLACK))
        .collect();
    assert_eq!(outlines, expected);
}

#[test]
fn lists_what_text_boxes_have_that_the_ir_does_not_hold_once_where_it_is_first_met() {
    let plain = |body: &str| inline(&shape("", &p("x"), body));
    let with = |properties: &str| inline(&shape(properties, &p("x"), ""));
    let first_of_chain = inline(
        r#"<wps:spPr/><wps:txbx id="1"><w:txbxContent><w:p><w:r><w:t>Chained</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/>"#,
    );
    let later_in_chain = inline(r#"<wps:spPr/><wps:linkedTxbx id="1" seq="1"/><wps:bodyPr/>"#);
    let runs = [
        // Nothing to list: a rectangle, upright, across, of one column, its text cut off at
        // its bottom as Word cuts it in every box.
        inline(&shape(
            r#"<a:xfrm rot="21600000"/><a:prstGeom prst="rect"/><a:effectLst/>"#,
            &p("x"),
            r#"vertOverflow="clip""#,
        )),
        first_of_chain,
        later_in_chain,
        with(r#"<a:xfrm rot="5400000"/>"#),
        plain(r#"vert="vert270""#),
        plain(r#"fromWordArt="1""#),
        plain(r#"numCol="2""#),
        with(r#"<a:prstGeom prst="roundRect"/>"#),
        with(r#"<a:effectLst><a:outerShdw blurRad="1"/></a:effectLst>"#),
        plain(r#"vertOverflow="ellipsis""#),
        plain(r#"lIns="-12700""#),
    ];
    // Each feature once, however many boxes have it.
    let body = format!("<w:p>{}</w:p><w:p>{}</w:p>", runs.concat(), runs.concat());
    let translation = translate(&open(&body));
    let at = |index: usize| format!("sections[0].blocks[0].inlines[{index}].content: ");
    let expected = [
        (
            1,
            "a chain of linked text boxes (wps:linkedTxbx, or mso-next-textbox in VML) is drawn with all its text in its first box, here and wherever else the document has one",
        ),
        (
            3,
            "a turned text box (a:xfrm rot, or rotation in VML) is drawn upright, here and wherever else the document has one",
        ),
        (
            4,
            "vertical text in a text box (wps:bodyPr vert, or layout-flow in VML) is drawn across, here and wherever else the document has some",
        ),
        (
            5,
            "WordArt (fromWordArt, or a:prstTxWarp) is drawn as plain text in a box, here and wherever else the document has some",
        ),
        (
            6,
            "the columns of a text box (numCol) are drawn as one, here and wherever else the document has them",
        ),
        (
            7,
            "a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one",
        ),
        (
            8,
            "a text box's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d, or v:shadow) is not drawn, here and wherever else the document has one",
        ),
        (
            9,
            "text taller than a text box that ends it in an ellipsis (vertOverflow ellipsis) is cut off at its bottom without one, here and wherever else the document has some",
        ),
        (
            10,
            "a text box's negative inset (lIns, tIns, rIns, bIns, or inset in VML) is taken as 0, here and wherever else the document has one",
        ),
    ];
    let expected: Vec<String> = expected
        .iter()
        .map(|(index, message)| format!("{}{message}", at(*index)))
        .collect();
    assert_eq!(listed(&translation), expected);
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), runs.len());
    // The chain's text is in its first box; a later box shows none of its own.
    assert_eq!(texts(text_box(&inlines[1]).blocks()), ["Chained"]);
    assert!(text_box(&inlines[2]).blocks().is_empty());
    assert_eq!(text_box(&inlines[10]).insets(), insets(0.0, 3.6, 7.2, 3.6));
}

#[test]
fn lists_the_shapes_and_shadows_of_vml_text_boxes_but_not_their_rectangles() {
    let vml = |shape: &str| {
        pict(&format!(
            r##"<v:shapetype id="_x0000_t202" o:spt="202" path="m,l,21600r21600,l21600,xe"/><v:shapetype id="_x0000_t62" o:spt="62"/>{shape}"##
        ))
    };
    let content = format!("<w:txbxContent>{}</w:txbxContent>", p("x"));
    let shape = |name: &str, attributes: &str, children: &str| {
        vml(&format!(
            r#"<v:{name} style="width:10pt;height:10pt" {attributes}>{children}<v:textbox>{content}</v:textbox></v:{name}>"#
        ))
    };
    let unlisted = [
        shape("rect", "", ""),
        shape("shape", r##"type="#_x0000_t202""##, ""),
        shape("shape", r#"o:spt="1""#, ""),
        // A shape type the document does not define, as Word's picture frame.
        shape("shape", r##"type="#_x0000_t75""##, ""),
        shape("shape", "", r#"<v:shadow on="f"/>"#),
    ];
    let translation = translate(&open(&format!("<w:p>{}</w:p>", unlisted.concat())));
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        listed(&translation)
    );
    assert_eq!(paragraphs(&translation)[0].inlines().len(), unlisted.len());

    let shaped = "a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one";
    let shadow = "a text box's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d, or v:shadow) is not drawn, here and wherever else the document has one";
    for (listed_shape, message) in [
        (shape("roundrect", "", ""), shaped),
        (shape("oval", "", ""), shaped),
        // A callout, by its shape type or its own.
        (shape("shape", r##"type="#_x0000_t62""##, ""), shaped),
        (
            shape("shape", r##"type="#_x0000_t202" o:spt="62""##, ""),
            shaped,
        ),
        (shape("rect", "", r#"<v:shadow on="t"/>"#), shadow),
        (shape("rect", "", r#"<v:shadow on=""/>"#), shadow),
    ] {
        let translation = translate(&open(&format!("<w:p>{listed_shape}</w:p>")));
        assert_eq!(
            listed(&translation),
            [format!(
                "sections[0].blocks[0].inlines[0].content: {message}"
            )],
            "{listed_shape}"
        );
    }
}

/// The shape properties of a text box, the fill and the outline it gets, and what is
/// listed for it.
type Case = (
    String,
    Option<Color>,
    Option<ir::Border>,
    &'static [&'static str],
);

#[test]
fn draws_a_text_box_s_fill_and_line_as_the_ir_can_and_lists_the_rest() {
    const GRADIENT: &str = "a text box's gradient or pattern fill (a:gradFill, a:pattFill, or a v:fill of that type) is drawn in its first colour, here and wherever else the document has one";
    const PICTURE: &str = "a text box's picture fill (a:blipFill, or a v:fill of type tile or frame) is left out, here and wherever else the document has one";
    const TRANSPARENT: &str = "a text box's partly transparent fill or line (a:alpha, or opacity in VML) is drawn opaque, here and wherever else the document has one";
    const BLACK: &str = "a text box's line in a gradient, a pattern or a colour the document does not define is drawn black, here and wherever else the document has one";
    const DASHES: &str = "a text box's line of dashes of the document's own lengths (a:custDash, or numbers in dashstyle) or of dashes on a double or triple line is drawn with plain dashes or solid, here and wherever else the document has one";
    let green = r#"<a:srgbClr val="00FF00"/>"#;
    let half_green = r#"<a:srgbClr val="00FF00"><a:alpha val="50000"/></a:srgbClr>"#;
    let clear_green = r#"<a:srgbClr val="00FF00"><a:alpha val="0"/></a:srgbClr>"#;
    let line = |attributes: &str, fill: &str, dashes: &str| {
        format!(r#"<a:ln w="12700"{attributes}>{fill}{dashes}</a:ln>"#)
    };
    let solid = |color: &str| format!("<a:solidFill>{color}</a:solidFill>");
    let gradient = format!(
        r#"<a:gradFill><a:gsLst><a:gs pos="0">{green}</a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs></a:gsLst></a:gradFill>"#
    );
    let pattern = format!(
        r#"<a:pattFill prst="pct5"><a:fgClr>{green}</a:fgClr><a:bgClr><a:srgbClr val="FFFFFF"/></a:bgClr></a:pattFill>"#
    );
    let custom = r#"<a:custDash><a:ds d="100000" sp="100000"/></a:custDash>"#;
    let dash = r#"<a:prstDash val="dash"/>"#;
    let green_fill = Some(Color::rgb(0, 255, 0));
    let thin = |style, color| {
        Some(
            ir::Border::default()
                .with_style(style)
                .with_width(Pt(1.0))
                .with_color(color),
        )
    };
    let rgb = |red, green, blue| ir::ColorValue::Rgb(Color::rgb(red, green, blue));
    let single = ir::BorderStyle::Single;
    let cases: [Case; 11] = [
        (gradient.clone(), green_fill, None, &[GRADIENT]),
        (pattern, green_fill, None, &[GRADIENT]),
        ("<a:blipFill/>".to_owned(), None, None, &[PICTURE]),
        // Fully transparent: no fill, and nothing to list.
        (solid(clear_green), None, None, &[]),
        (solid(half_green), green_fill, None, &[TRANSPARENT]),
        (
            line("", &gradient, ""),
            None,
            thin(single, ir::ColorValue::Auto),
            &[BLACK],
        ),
        (
            line("", &solid(green), custom),
            None,
            thin(ir::BorderStyle::Dashed, rgb(0, 255, 0)),
            &[DASHES],
        ),
        (
            line(r#" cmpd="dbl""#, &solid(green), dash),
            None,
            thin(ir::BorderStyle::Double, rgb(0, 255, 0)),
            &[DASHES],
        ),
        (line("", &solid(clear_green), ""), None, None, &[]),
        (
            line("", &solid(half_green), ""),
            None,
            thin(single, rgb(0, 255, 0)),
            &[TRANSPARENT],
        ),
        // Each listed once.
        (
            format!("{gradient}{}", line("", &solid(half_green), custom)),
            green_fill,
            thin(ir::BorderStyle::Dashed, rgb(0, 255, 0)),
            &[GRADIENT, TRANSPARENT, DASHES],
        ),
    ];
    for (properties, fill, outline, expected) in cases {
        let run = inline(&shape(&properties, &p("x"), ""));
        let translation = translate(&open(&format!("<w:p>{run}{run}</w:p>")));
        let expected: Vec<String> = expected
            .iter()
            .map(|message| format!("sections[0].blocks[0].inlines[0].content: {message}"))
            .collect();
        assert_eq!(listed(&translation), expected, "{properties}");
        for inline in paragraphs(&translation)[0].inlines() {
            let text_box = text_box(inline);
            assert_eq!(
                (text_box.fill(), text_box.outline()),
                (fill, outline),
                "{properties}"
            );
        }
    }
}

#[test]
fn lists_each_feature_of_a_text_box_the_ir_does_not_hold() {
    let cases = [
        (
            r#"<wps:spPr><a:prstGeom prst="ellipse"/></wps:spPr>"#,
            "",
            "a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one",
        ),
        (
            r#"<wps:spPr><a:custGeom/></wps:spPr>"#,
            "",
            "a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one",
        ),
        (
            r#"<wps:spPr><a:effectLst><a:glow rad="1"/></a:effectLst></wps:spPr>"#,
            "",
            "a text box's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d, or v:shadow) is not drawn, here and wherever else the document has one",
        ),
        (
            "<wps:spPr/>",
            r#"vert="eaVert""#,
            "vertical text in a text box (wps:bodyPr vert, or layout-flow in VML) is drawn across, here and wherever else the document has some",
        ),
        (
            "<wps:spPr/>",
            r#"bIns="-1""#,
            "a text box's negative inset (lIns, tIns, rIns, bIns, or inset in VML) is taken as 0, here and wherever else the document has one",
        ),
        (
            "<wps:spPr/>",
            r#"vertOverflow="ellipsis""#,
            "text taller than a text box that ends it in an ellipsis (vertOverflow ellipsis) is cut off at its bottom without one, here and wherever else the document has some",
        ),
    ];
    for (properties, body, message) in cases {
        let run = inline(&format!(
            "{properties}<wps:txbx><w:txbxContent>{}</w:txbxContent></wps:txbx><wps:bodyPr {body}/>",
            p("x")
        ));
        let translation = translate(&open(&format!("<w:p>{run}</w:p>")));
        assert_eq!(
            listed(&translation),
            [format!(
                "sections[0].blocks[0].inlines[0].content: {message}"
            )],
            "{properties} {body}"
        );
    }
}

#[test]
fn places_what_a_text_box_leaves_out_inside_the_box_also_in_a_field_s_result() {
    let reference = r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#;
    let boxed = inline(&shape(r#"<a:prstGeom prst="roundRect"/>"#, reference, ""));
    let field = |content: &str| {
        format!(
            r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>QUOTE "x"</w:instrText></w:r>{content}<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Result</w:t></w:r>{boxed}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#
        )
    };
    // A box in an instruction shows nothing, and lists nothing: here in that of a field,
    // and in that of a field in the result of another.
    let nested = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>QUOTE "x"</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Outer</w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>QUOTE "y"</w:instrText></w:r>{boxed}<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Inner</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#
    );
    let body = format!(
        "<w:p><w:r><w:t>Before</w:t></w:r>{boxed}</w:p><w:p><w:r><w:t>Text</w:t></w:r>{}</w:p><w:p>{nested}</w:p>",
        field(&boxed)
    );
    let translation = translate(&open(&body));
    assert_eq!(
        listed(&translation),
        [
            "sections[0].blocks[0].inlines[1].content: a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one",
            "sections[0].blocks[0].inlines[1].content.blocks[0].inlines: a reference to a footnote inside a text box is left out",
            "sections[0].blocks[1].inlines[1].result[1].content.blocks[0].inlines: a reference to a footnote inside a text box is left out",
        ]
    );
    let paragraphs = paragraphs(&translation);
    assert!(text_box(&paragraphs[0].inlines()[1]).blocks().len() == 1);
    let ir::Inline::Field(field) = &paragraphs[1].inlines()[1] else {
        panic!("a field: {:?}", paragraphs[1].inlines());
    };
    assert_eq!(field.result().len(), 2);
    text_box(&field.result()[1]);
    let [ir::Inline::Field(field)] = paragraphs[2].inlines() else {
        panic!("a field: {:?}", paragraphs[2].inlines());
    };
    assert!(
        field
            .result()
            .iter()
            .all(|inline| matches!(inline, ir::Inline::Text { .. })),
        "{:?}",
        field.result()
    );
}

#[test]
fn leaves_out_vml_groups_hidden_boxes_and_boxes_without_a_size() {
    let content = format!("<w:txbxContent>{}</w:txbxContent>", p("x"));
    let vml_box = |style: &str| {
        format!(r#"<v:shape style="{style}"><v:textbox>{content}</v:textbox></v:shape>"#)
    };
    let cases = [
        (
            pict(&format!(
                r#"<v:group style="width:10pt;height:10pt" coordsize="100,100">{}</v:group>"#,
                vml_box("width:100;height:100")
            )),
            0,
            vec!["a group of VML shapes is left out, with the text boxes in it (w:pict)"],
        ),
        (
            pict(&format!(
                r#"<v:rect style="width:1pt;height:1pt"/>{}"#,
                vml_box("width:10pt;height:10pt")
            )),
            1,
            vec!["a VML drawing's shapes other than its first text box are left out (w:pict)"],
        ),
        (
            pict(&format!(
                r#"{}<v:group style="width:10pt;height:10pt">{}</v:group>"#,
                vml_box("width:10pt;height:10pt"),
                vml_box("width:100;height:100")
            )),
            1,
            vec!["a VML drawing's shapes other than its first text box are left out (w:pict)"],
        ),
        (
            pict(&format!(
                r#"<v:group style="width:10pt;height:10pt">{}</v:group>{}"#,
                vml_box("width:100;height:100"),
                vml_box("width:10pt;height:10pt")
            )),
            1,
            vec!["a VML drawing's shapes other than its first text box are left out (w:pict)"],
        ),
        // Word does not show a hidden shape.
        (
            pict(&vml_box("visibility:hidden;width:10pt;height:10pt")),
            0,
            vec![],
        ),
        (
            pict(&vml_box("width:10pt")),
            0,
            vec!["a text box without a size is left out"],
        ),
        (
            format!(
                r#"<w:r><w:drawing {NAMESPACES}><wp:inline><wp:docPr id="1" name="Text Box 1"/>{}</wp:inline></w:drawing></w:r>"#,
                graphic(&shape("", &p("x"), ""))
            ),
            0,
            vec!["a text box without a size is left out"],
        ),
        (
            pict(r#"<v:rect style="width:1pt;height:1pt"/>"#),
            0,
            vec![
                "a VML drawing that shows no picture or text box (a shape or group) is left out (w:pict)",
            ],
        ),
    ];
    for (run, objects, expected) in cases {
        let translation = translate(&open(&format!("<w:p>{run}</w:p>")));
        let messages: Vec<&str> = translation
            .left_out()
            .iter()
            .map(ReportEntry::message)
            .collect();
        assert_eq!(messages, expected, "{run}");
        assert_eq!(
            paragraphs(&translation)[0].inlines().len(),
            objects,
            "{run}"
        );
    }
}

#[test]
fn lists_once_that_text_does_not_wrap_around_floating_drawings_left_out() {
    use super::drawing::{anchored, with_images};
    // The layout writes the same words where it draws a floating object; the corpus gate's
    // row 11 looks for "wrap" in a feature-unsupported entry (#303, #584).
    let entry = "text does not wrap around floating objects yet: where a shape or drawing that is left out floats with text wrapping around it, the text stands as if it were not there, here and wherever else the document has one";
    // A floating drawing of a shape holding `shape`, with this wrapping element, and a
    // size or none.
    let floating_with = |wrap: &str, sized: bool, shape: &str| {
        let extent = if sized {
            r#"<wp:extent cx="1270000" cy="635000"/>"#
        } else {
            ""
        };
        format!(
            r#"<w:r><w:drawing {NAMESPACES}><wp:anchor simplePos="0" relativeHeight="5" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>127000</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>254000</wp:posOffset></wp:positionV>{extent}{wrap}<wp:docPr id="2" name="Shape"/>{}</wp:anchor></w:drawing></w:r>"#,
            graphic(shape)
        )
    };
    // A shape that shows neither a picture nor a text box, and a text box.
    let rect = "<wps:spPr/>";
    let text = shape("", &p("x"), "");
    let square = r#"<wp:wrapSquare wrapText="bothSides"/>"#;
    let vml_rect = |position: &str, wrap: &str| {
        pict(&format!(
            r#"<v:rect style="{position}width:10pt;height:10pt">{wrap}</v:rect>"#
        ))
    };
    // A floating VML picture that wraps, with a size or none.
    let vml_floating_picture = |sized: bool| {
        let height = if sized { "height:10pt;" } else { "" };
        format!(
            r#"<v:shape style="position:absolute;width:10pt;{height}"><v:imagedata r:id="rIdPng"/><w10:wrap type="square"/></v:shape>"#
        )
    };
    let vml_group = format!(
        r#"<v:group style="position:absolute;width:10pt;height:10pt" coordsize="100,100"><w10:wrap type="square"/><v:shape style="width:100;height:100"><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape></v:group>"#,
        p("x")
    );
    let cases = [
        // Left out, but no text wraps around them: floating over the text, in the line, or
        // VML in the line, whatever its w10:wrap says.
        (floating_with("<wp:wrapNone/>", true, rect), false),
        (inline(rect), false),
        (
            vml_rect("position:absolute;", r#"<w10:wrap type="none"/>"#),
            false,
        ),
        (vml_rect("", r#"<w10:wrap type="square"/>"#), false),
        // Drawn: the layout lists wrapping where it places a floating object.
        (floating_with(square, true, &text), false),
        // Left out, with text wrapping around them.
        (floating_with(square, true, rect), true),
        (
            floating_with("<wp:wrapTight wrapText=\"bothSides\"/>", true, rect),
            true,
        ),
        (
            floating_with("<wp:wrapThrough wrapText=\"bothSides\"/>", true, rect),
            true,
        ),
        (floating_with("<wp:wrapTopAndBottom/>", false, &text), true),
        (
            anchored(
                "rIdPng",
                "",
                r#"<wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:wrapSquare wrapText="bothSides"/>"#,
            ),
            true,
        ),
        (
            vml_rect("position:absolute;", r#"<w10:wrap type="topAndBottom"/>"#),
            true,
        ),
        (pict(&vml_group), true),
        // A VML picture without a size, also as the preview of an embedded object.
        (pict(&vml_floating_picture(false)), true),
        (
            format!(
                r#"<w:r><w:object {NAMESPACES}>{}<o:OLEObject Type="Embed" ProgID="Package"/></w:object></w:r>"#,
                vml_floating_picture(false)
            ),
            true,
        ),
        // An embedded object shown by a floating drawing that wraps.
        (
            format!(
                r#"<w:r><w:object {NAMESPACES}>{}</w:object></w:r>"#,
                floating_with(square, true, rect)
                    .trim_start_matches("<w:r>")
                    .trim_end_matches("</w:r>")
            ),
            true,
        ),
        // A drawn picture or text box beside another shape that is left out: listed where
        // the one left out wraps, not where only the drawn one does, which the layout lists.
        (
            pict(&format!(
                "{}{}",
                vml_floating_picture(true),
                r#"<v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="square"/></v:rect>"#
            )),
            true,
        ),
        (
            pict(&format!(
                "{}{}",
                vml_floating_picture(true),
                r#"<v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="none"/></v:rect>"#
            )),
            false,
        ),
        (
            pict(&format!(
                r#"<v:shape style="position:absolute;width:10pt;height:10pt"><w10:wrap type="square"/><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape><v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="square"/></v:rect>"#,
                p("x")
            )),
            true,
        ),
        (
            pict(&format!(
                r#"<v:shape style="position:absolute;width:10pt;height:10pt"><w10:wrap type="square"/><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape><v:rect style="position:absolute;width:5pt;height:5pt"/>"#,
                p("x")
            )),
            false,
        ),
        (
            pict(&format!(
                r#"<v:shape style="position:absolute;width:10pt;height:10pt"><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape><v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="tight"/></v:rect>"#,
                p("x")
            )),
            true,
        ),
        // A hidden picture is not drawn, nor counted: its neighbour that wraps is listed.
        (
            pict(&format!(
                "{}{}",
                vml_floating_picture(true)
                    .replace("position:absolute;", "visibility:hidden;position:absolute;"),
                r#"<v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="square"/></v:rect>"#
            )),
            true,
        ),
        // A hidden text box is not drawn, nor counted: its neighbour that wraps is listed.
        (
            pict(&format!(
                r#"<v:shape style="visibility:hidden;position:absolute;width:10pt;height:10pt"><w10:wrap type="square"/><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape><v:rect style="position:absolute;width:5pt;height:5pt"><w10:wrap type="square"/></v:rect>"#,
                p("x")
            )),
            true,
        ),
        // An embedded object shown by a drawing over the text, or in the line, which does
        // not wrap whatever it holds.
        (
            format!(
                r#"<w:r><w:object {NAMESPACES}>{}</w:object></w:r>"#,
                floating_with("<wp:wrapNone/>", true, rect)
                    .trim_start_matches("<w:r>")
                    .trim_end_matches("</w:r>")
            ),
            false,
        ),
        (
            format!(
                r#"<w:r><w:object {NAMESPACES}>{}</w:object></w:r>"#,
                inline(rect)
                    .trim_start_matches("<w:r>")
                    .trim_end_matches("</w:r>")
                    .replace(
                        "<wp:docPr ",
                        r#"<wp:wrapSquare wrapText="bothSides"/><wp:docPr "#
                    )
            ),
            false,
        ),
        // A hidden shape, which Word does not show.
        (
            vml_rect(
                "visibility:hidden;position:absolute;",
                r#"<w10:wrap type="square"/>"#,
            ),
            false,
        ),
    ];
    for (run, listed) in &cases {
        let translation = translate(&with_images(&format!("<w:p>{run}</w:p>")));
        let wraps: Vec<String> = translation
            .left_out()
            .iter()
            .filter(|entry| entry.message().contains("wrap"))
            .map(|entry| format!("{}: {}", entry.location(), entry.message()))
            .collect();
        let expected: Vec<String> = if *listed {
            vec![format!("sections[0].blocks[0].inlines: {entry}")]
        } else {
            vec![]
        };
        assert_eq!(wraps, expected, "{run}");
    }

    // Once per document, where it is first met: the second paragraph.
    let body = format!(
        "<w:p>{}</w:p><w:p>{}</w:p><w:p>{}</w:p>",
        cases[0].0, cases[5].0, cases[10].0
    );
    let translation = translate(&with_images(&body));
    let wraps: Vec<String> = translation
        .left_out()
        .iter()
        .filter(|entry| entry.message().contains("wrap"))
        .map(|entry| format!("{}: {}", entry.location(), entry.message()))
        .collect();
    assert_eq!(wraps, [format!("sections[0].blocks[1].inlines: {entry}")]);
    assert!(
        translation
            .left_out()
            .iter()
            .filter(|entry| entry.message().contains("wrap"))
            .all(|entry| entry.kind() == officewright_layout::ReportKind::FeatureUnsupported)
    );
}

#[test]
fn translates_no_text_box_inside_a_text_box() {
    // The document leaves out the content of a box in a box as it opens, so that the IR,
    // which refuses one, holds none.
    let inner = inline(&shape("", &p("Inner"), ""));
    let outer = inline(&shape(
        "",
        &format!("<w:p>{inner}<w:r><w:t>Outer</w:t></w:r></w:p>"),
        "",
    ));
    let translation = translate(&open(&format!("<w:p>{outer}</w:p>")));
    let boxed = text_box(&paragraphs(&translation)[0].inlines()[0]);
    assert_eq!(texts(boxed.blocks()), ["Outer"]);
    assert_eq!(
        listed(&translation),
        [
            "sections[0].blocks[0].inlines[0].content.blocks[0].inlines: a drawing that shows no picture (a shape, chart or group) is left out"
        ]
    );
}

#[test]
fn translates_tables_nested_to_the_limit_around_and_in_a_text_box_on_a_small_stack() {
    // A text box's blocks are translated where its paragraph is, as a note's are, and
    // their tables count their depth on from those around the box: the IR's limit on
    // nesting bounds the recursion through both.
    let half = ir::MAX_TABLE_DEPTH / 2;
    let nested = |inside: &str| {
        format!(
            "{}{inside}{}",
            "<w:tbl><w:tr><w:tc>".repeat(half),
            "</w:tc></w:tr></w:tbl><w:p/>".repeat(half)
        )
    };
    let boxed = inline(&shape("", &nested("<w:p/>"), ""));
    let body = nested(&format!("<w:p>{boxed}</w:p>"));
    let options = LoadOptions::new().with_limits(Limits::new().with_max_xml_depth(1 << 12));
    let document = options.open_bytes(docx(&body)).unwrap();
    let kept = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("100 nested tables around and in a text box on 1.5 MiB of stack".into())
            .stack_size(1_536 * 1024)
            .spawn_scoped(scope, || {
                let translation = document.to_layout_ir();
                assert!(translation.document().validate().is_ok());
                fn depth(mut blocks: &[ir::Block]) -> (usize, &[ir::Block]) {
                    let mut depth = 0;
                    while let Some(ir::Block::Table(table)) = blocks.first() {
                        depth += 1;
                        blocks = table.rows()[0].cells()[0].blocks();
                    }
                    (depth, blocks)
                }
                let (around, blocks) = depth(translation.document().sections()[0].blocks());
                let ir::Block::Paragraph(paragraph) = &blocks[0] else {
                    panic!("not a paragraph");
                };
                let (inside, _) = depth(text_box(&paragraph.inlines()[0]).blocks());
                (around, inside)
            })
            .unwrap()
            .join()
            .unwrap()
    });
    assert_eq!(kept, (half, half));
}

#[test]
fn keeps_the_note_references_after_a_text_box_and_leaves_out_those_in_it() {
    // From the review of #519: a reference after a box must not be taken as in one.
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}">{}</w:footnotes>"#,
        ["1", "2", "3"]
            .map(|id| format!(r#"<w:footnote w:id="{id}"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t>Note {id}</w:t></w:r></w:p></w:footnote>"#))
            .concat()
    );
    let reference = |id: &str| format!(r#"<w:r><w:footnoteReference w:id="{id}"/></w:r>"#);
    let boxed = inline(&shape("", &format!("<w:p>{}</w:p>", reference("1")), ""));
    let body = format!(
        "<w:p>{boxed}{}</w:p><w:p>{}</w:p>",
        reference("2"),
        reference("3")
    );
    let translation = translate(&with_parts(
        &body,
        &[("footnotes", "footnotes.xml", footnotes)],
    ));
    assert_eq!(
        listed(&translation),
        [
            "sections[0].blocks[0].inlines[0].content.blocks[0].inlines: a reference to a footnote inside a text box is left out"
        ]
    );
    let paragraphs = paragraphs(&translation);
    let references = |paragraph: &ir::Paragraph| {
        paragraph
            .inlines()
            .iter()
            .filter(|inline| matches!(inline, ir::Inline::NoteReference { .. }))
            .count()
    };
    assert_eq!(
        (references(paragraphs[0]), references(paragraphs[1])),
        (1, 1)
    );
    assert!(text_box(&paragraphs[0].inlines()[0]).blocks().len() == 1);
}

#[test]
fn translates_no_embedded_object_in_a_field_s_instruction() {
    // From the review of #519: an object in an instruction shows nothing, and lists
    // nothing; one without a preview elsewhere is listed.
    let object = format!(r#"<w:r><w:object {NAMESPACES} w:dxaOrig="1440" w:dyaOrig="720"/></w:r>"#);
    let body = format!(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>EMBED x</w:instrText></w:r>{object}<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Result</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p><w:p>{object}</w:p>"#
    );
    let translation = translate(&open(&body));
    assert_eq!(
        listed(&translation),
        [
            "sections[0].blocks[1].inlines: an embedded object without a preview picture is left out (w:object)"
        ]
    );
}

#[test]
fn anchors_justified_and_distributed_text_as_the_ir_says() {
    // ST_TextAnchoringType's `just` and `dist`, which Word does not offer for a text box:
    // centred and at the top, as the IR's `TextBoxAnchor` takes them.
    let body: String = ["just", "dist", "t", "ctr", "b"]
        .map(|anchor| inline(&shape("", &p("x"), &format!(r#"anchor="{anchor}""#))))
        .concat();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    let anchors: Vec<ir::TextBoxAnchor> = paragraphs(&translation)[0]
        .inlines()
        .iter()
        .map(|inline| text_box(inline).anchor())
        .collect();
    assert_eq!(
        anchors,
        [
            ir::TextBoxAnchor::Center,
            ir::TextBoxAnchor::Top,
            ir::TextBoxAnchor::Top,
            ir::TextBoxAnchor::Center,
            ir::TextBoxAnchor::Bottom,
        ]
    );
}
