//! Lines and horizontal rules in the translation into the layout IR: their shapes, frames
//! and places, the width a rule spans, and what a line has that the IR does not hold.

use officewright_core::Color;
use officewright_layout::ReportEntry;
use officewright_layout::ir;

use super::layout::{paragraphs, translate};
use super::*;

/// The namespaces of drawings and VML that the test documents do not declare.
const NAMESPACES: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word""#;

/// The section of the tests: A4, margins of 1 in, so 451.3 pt of text across.
const SECTION: &str = r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr>"#;

/// A run with a line in the line of text, 100 pt long, of this transform and line.
fn inline_line(xfrm: &str, line: &str) -> String {
    format!(
        r#"<w:r><w:drawing {NAMESPACES}><wp:inline><wp:extent cx="1270000" cy="0"/><wp:effectExtent l="0" t="0" r="12700" b="0"/><wp:docPr id="1" name="Line 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvCnPr/><wps:spPr>{xfrm}<a:prstGeom prst="line"/>{line}</wps:spPr><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

/// A run with a VML drawing of `shapes`.
fn pict(shapes: &str) -> String {
    format!("<w:r><w:pict {NAMESPACES}>{shapes}</w:pict></w:r>")
}

/// A run with a horizontal rule of this `style` and these attributes.
fn rule(style: &str, attributes: &str) -> String {
    pict(&format!(
        r#"<v:rect style="{style}" o:hr="t" {attributes} stroked="f"/>"#
    ))
}

/// The shape an inline shows, with its frame.
fn shape(inline: &ir::Inline) -> (ir::Shape, ir::Size) {
    let (content, size) = match inline {
        ir::Inline::Object(object) => (object.content(), object.size()),
        ir::Inline::Anchored(object) => (object.content(), object.size()),
        other => panic!("not an object: {other:?}"),
    };
    match content {
        ir::ObjectContent::Shape(shape) => (*shape, size),
        other => panic!("not a shape: {other:?}"),
    }
}

/// The width of the room a horizontal rule takes in its line, that of its paragraph's
/// text: its own width with what is left free beside it, or without what sticks out.
fn room(inline: &ir::Inline) -> f64 {
    let ir::Inline::Object(object) = inline else {
        panic!("not an object in the line: {inline:?}");
    };
    let extent = object.effect_extent();
    extent.left().0 + object.size().width().0 + extent.right().0
}

#[test]
fn translates_lines_as_shapes_in_the_line_and_floating() {
    let body = format!(
        "<w:p>{}{}{}</w:p>{SECTION}",
        inline_line(
            "",
            r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="123456"/></a:solidFill><a:prstDash val="sysDash"/></a:ln>"#
        ),
        pict(
            r#"<v:line from="0,6pt" to="432pt,6pt" strokeweight="1pt"><v:stroke dashstyle="dash"/></v:line>"#
        ),
        pict(
            r#"<v:line style="position:absolute;z-index:-3;mso-position-horizontal-relative:margin;mso-position-vertical-relative:paragraph" from="0,30pt" to="20pt,10pt"><w10:wrap type="topAndBottom"/></v:line>"#
        ),
    );
    let translation = translate(&open(&body));
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), 3);

    let ir::Inline::Object(object) = &inlines[0] else {
        panic!("a line in the line: {:?}", inlines[0]);
    };
    assert_eq!(
        object.effect_extent(),
        ir::Insets::default().with_right(Pt(1.0))
    );
    let (drawn, size) = shape(&inlines[0]);
    assert_eq!(size, ir::Size::new(Pt(100.0), Pt(0.0)));
    assert_eq!(
        drawn,
        ir::Shape::new(ir::ShapeGeometry::LineDown).with_line(Some(
            ir::ShapeLine::default()
                .with_width(Pt(1.0))
                .with_color(Color::rgb(0x12, 0x34, 0x56))
                .with_dash(ir::LineDash::SystemDash)
        ))
    );

    // Word places a VML line in the line from its character and the top of its line.
    let ir::Inline::Anchored(anchored) = &inlines[1] else {
        panic!("a VML line placed from its line: {:?}", inlines[1]);
    };
    assert_eq!(
        (anchored.horizontal(), anchored.vertical()),
        (
            ir::HorizontalAnchor::default()
                .with_relative_to(ir::HorizontalReference::Character)
                .with_placement(ir::HorizontalPlacement::Offset(Pt(0.0))),
            ir::VerticalAnchor::default()
                .with_relative_to(ir::VerticalReference::Line)
                .with_placement(ir::VerticalPlacement::Offset(Pt(0.0)))
        )
    );
    assert_eq!(anchored.wrap(), ir::Wrap::None);
    assert!(!anchored.behind_text());
    let (drawn, size) = shape(&inlines[1]);
    assert_eq!(size, ir::Size::new(Pt(432.0), Pt(0.0)));
    assert_eq!(drawn.geometry(), ir::ShapeGeometry::LineDown);
    assert_eq!(
        drawn.line().map(|line| line.dash()),
        Some(ir::LineDash::Dash)
    );

    // A floating line's frame starts where its ends are nearest the top left corner, and the
    // line rises from its left.
    let ir::Inline::Anchored(floating) = &inlines[2] else {
        panic!("a floating line: {:?}", inlines[2]);
    };
    assert_eq!(
        (
            floating.horizontal().placement(),
            floating.vertical().placement()
        ),
        (
            ir::HorizontalPlacement::Offset(Pt(0.0)),
            ir::VerticalPlacement::Offset(Pt(10.0))
        )
    );
    assert_eq!(floating.wrap(), ir::Wrap::TopAndBottom);
    assert!(floating.behind_text());
    let (drawn, size) = shape(&inlines[2]);
    assert_eq!(size, ir::Size::new(Pt(20.0), Pt(20.0)));
    assert_eq!(drawn.geometry(), ir::ShapeGeometry::LineUp);
    assert_eq!(
        drawn.line(),
        Some(ir::ShapeLine::default().with_width(Pt(0.75)))
    );
    assert!(
        translation.left_out().is_empty(),
        "{:?}",
        translation.left_out()
    );
}

#[test]
fn lists_what_a_line_has_that_the_ir_does_not_hold_once_each() {
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}{}{}</w:p>{SECTION}",
        inline_line(r#"<a:xfrm rot="2700000"/>"#, ""),
        inline_line(
            "",
            r#"<a:ln w="12700" cmpd="dbl"><a:solidFill><a:srgbClr val="000000"><a:alpha val="50000"/></a:srgbClr></a:solidFill><a:custDash><a:ds d="100000" sp="100000"/></a:custDash><a:headEnd type="arrow"/></a:ln>"#
        ),
        inline_line(
            "",
            r#"<a:ln><a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs></a:gsLst></a:gradFill></a:ln>"#
        ),
        // The same again, and a line of no colour at all, list nothing more.
        inline_line(r#"<a:xfrm rot="2700000"/>"#, ""),
        pict(
            r#"<v:line from="0,0" to="1pt,1pt" style="rotation:30"><v:stroke opacity="0.5" endarrow="block" linestyle="thinThin" dashstyle="1 2 3"/></v:line>"#
        ),
        pict(r#"<v:line from="0,0" to="1pt,1pt"><v:stroke opacity="0"/></v:line>"#),
        // Without its end it is left out; hidden, it is left out without an entry.
        pict(r#"<v:line from="0,0"/>"#),
        pict(r#"<v:line style="visibility:hidden" from="0,0" to="1pt,0"/>"#),
        // Its other shapes are listed.
        pict(r#"<v:line from="0,0" to="1pt,0"/><v:oval style="width:1pt;height:1pt"/>"#),
    );
    let translation = translate(&open(&body));
    let inlines = paragraphs(&translation)[0].inlines();
    assert_eq!(inlines.len(), 7);
    // A line of no colour still floats or stands where the document puts it.
    let (clear, _) = shape(&inlines[5]);
    assert_eq!(clear.line(), None);
    // A gradient is drawn black; dashes of the document's own, as dashes.
    let (gradient, _) = shape(&inlines[2]);
    assert_eq!(gradient.line().map(|line| line.color()), Some(Color::BLACK));
    let (custom, _) = shape(&inlines[1]);
    assert_eq!(
        custom.line().map(|line| line.dash()),
        Some(ir::LineDash::Dash)
    );
    let left_out: Vec<&str> = translation
        .left_out()
        .iter()
        .map(ReportEntry::message)
        .collect();
    assert_eq!(
        left_out,
        [
            "a turned line (a:xfrm rot, or rotation in VML) is drawn unturned, here and wherever else the document has one",
            "a line's arrowheads (a:headEnd and a:tailEnd, or startarrow and endarrow in VML) are not drawn, here and wherever else the document has them",
            "a line's partly transparent colour (a:alpha, or opacity in VML) is drawn opaque, here and wherever else the document has one",
            "a line of two or three strokes (cmpd, or linestyle in VML) is drawn as one, here and wherever else the document has one",
            "a line of dashes of the document's own lengths (a:custDash, or numbers in dashstyle) is drawn with plain dashes, here and wherever else the document has one",
            "a line in a gradient, a pattern or a colour the document does not define is drawn black, here and wherever else the document has one",
            "a line without a size is left out",
            "a VML drawing's shapes other than its first line or horizontal rule are left out (w:pict)",
        ]
    );
}

/// A document of Word 2013 and later (compatibility mode 15), as Word's references of the
/// horizontal rules are, with these parts besides its settings.
fn with_parts_2013(body: &str, parts: &[(&str, &str, String)]) -> Document {
    let settings = format!(
        r#"<w:settings xmlns:w="{W}"><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#
    );
    let mut parts = parts.to_vec();
    parts.push(("settings", "settings.xml", settings));
    with_parts(body, &parts)
}

/// [`with_parts_2013`] with no other part.
fn open_2013(body: &str) -> Document {
    with_parts_2013(body, &[])
}

#[test]
fn spans_a_rule_across_its_paragraph_as_it_is_aligned() {
    let body = format!(
        "<w:p>{}</w:p><w:p>{}</w:p><w:p>{}</w:p><w:p><w:pPr><w:ind w:left=\"720\" w:right=\"360\"/></w:pPr>{}</w:p><w:p>{}</w:p>{SECTION}",
        // As wide as the text, shaded.
        rule(
            "width:0;height:1.5pt",
            r##"o:hralign="center" o:hrstd="t" fillcolor="#a0a0a0""##
        ),
        // Half of it by its width, centred; a quarter by its share alone, at the right.
        rule(
            "width:225.65pt;height:1.5pt",
            r##"o:hrpct="500" o:hralign="center" fillcolor="#a0a0a0""##
        ),
        rule(
            "width:0;height:2pt",
            r#"o:hrpct="250" o:hralign="right" o:hrnoshade="t" fillcolor="red""#
        ),
        // Between the paragraph's indents, at the left.
        rule("width:0;height:9pt", r#"o:hrnoshade="t" filled="f""#),
        rule("width:0;height:1pt;visibility:hidden", ""),
    );
    let translation = translate(&open_2013(&body));
    let rules: Vec<(ir::Shape, ir::Size, ir::Insets)> = paragraphs(&translation)
        .iter()
        .flat_map(|paragraph| paragraph.inlines())
        .map(|inline| match inline {
            ir::Inline::Object(object) => {
                let (shape, size) = shape(inline);
                (shape, size, object.effect_extent())
            }
            other => panic!("not an object in the line: {other:?}"),
        })
        .collect();
    assert_eq!(rules.len(), 4);
    let near = |a: Pt, b: f64| (a.0 - b).abs() < 1e-9;
    let shaded = ir::Bevel::default()
        .with_width(Pt(0.24))
        .with_top_left(Color::rgb(0xA0, 0xA0, 0xA0))
        .with_bottom_right(Color::rgb(0xE3, 0xE3, 0xE3));
    let expected = [
        // Width, height, room at the left and right, fill, bevel.
        (
            451.3,
            1.5,
            0.0,
            0.0,
            Some(Color::rgb(0xA0, 0xA0, 0xA0)),
            Some(shaded),
        ),
        (
            225.65,
            1.5,
            112.825,
            112.825,
            Some(Color::rgb(0xA0, 0xA0, 0xA0)),
            Some(shaded),
        ),
        (
            112.825,
            2.0,
            338.475,
            0.0,
            Some(Color::rgb(0xFF, 0, 0)),
            None,
        ),
        (397.3, 9.0, 0.0, 0.0, None, None),
    ];
    for ((shape, size, extent), (width, height, left, right, fill, bevel)) in
        rules.iter().zip(expected)
    {
        assert!(
            near(size.width(), width) && near(size.height(), height),
            "{size:?}"
        );
        assert!(
            near(extent.left(), left) && near(extent.right(), right),
            "{extent:?}"
        );
        // Its bottom stands 0.48 pt below the baseline, as Word draws it.
        assert!(
            near(extent.top(), 0.0) && near(extent.bottom(), -0.48),
            "{extent:?}"
        );
        assert_eq!(shape.geometry(), ir::ShapeGeometry::Rectangle);
        assert_eq!(
            (shape.fill(), shape.bevel(), shape.line()),
            (fill, bevel, None)
        );
    }
    assert!(translation.left_out().is_empty());
}

#[test]
fn spans_a_rule_across_a_cell_that_stands_apart_from_the_others() {
    // Columns of 100 pt and a spacing of 5 pt, 10 between two cells and at the table's edges,
    // where its borders are besides: 1 pt at the start and three times 0.5 at the end.
    let cell = |properties: &str| {
        format!(
            "<w:tc><w:tcPr>{properties}</w:tcPr><w:p>{}</w:p></w:tc>",
            rule("width:0;height:1pt", "")
        )
    };
    let more = r#"<w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc>"#;
    let table = |spacing: &str| {
        format!(
            r#"<w:tbl><w:tblPr><w:tblCellSpacing {spacing}/><w:tblBorders><w:left w:val="single" w:sz="8"/><w:right w:val="double" w:sz="4"/><w:insideV w:val="single" w:sz="24"/></w:tblBorders><w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr>{}{}{}</w:tr><w:tr><w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="1"/></w:trPr>{}</w:tr><w:tr>{}</w:tr><w:tr>{}{more}{more}</w:tr><w:tr>{}</w:tr><w:tr>{}{}{}{}</w:tr></w:tbl>"#,
            cell(""),
            cell(""),
            cell(""),
            cell(""),
            cell(r#"<w:gridSpan w:val="3"/>"#),
            cell(r#"<w:hMerge w:val="restart"/>"#),
            cell(""),
            cell(""),
            cell(""),
            cell(""),
            cell(""),
        )
    };
    let widths = |spacing: &str| -> Vec<f64> {
        let body = format!("{}<w:p/>{SECTION}", table(spacing));
        let translation = translate(&open(&body));
        let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
            panic!("a table first");
        };
        table
            .rows()
            .iter()
            .flat_map(|row| row.cells())
            .map(|cell| {
                let ir::Block::Paragraph(paragraph) = &cell.blocks()[0] else {
                    panic!("a paragraph");
                };
                (shape(&paragraph.inlines()[0]).1.width().0 * 1e6).round() / 1e6
            })
            .collect()
    };
    let (start, end) = (5.0 + 10.0 + 1.0, 5.0 + 10.0 + 1.5);
    assert_eq!(
        widths(r#"w:w="100" w:type="dxa""#),
        [
            100.0 - start,
            90.0,
            100.0 - end,
            // The only cell of its row, between columns the row leaves out.
            100.0 - 10.0 - 10.0 - 2.5,
            300.0 - 10.0 - 10.0 - 2.5,
            // As wide with the two cells that continue its horizontal merge.
            300.0 - 10.0 - 10.0 - 2.5,
            // The only cell of a row that ends early: at the table's end, as it is with a
            // `w:gridAfter` for the columns it leaves out.
            100.0 - 10.0 - 10.0 - 2.5,
            // A row with a cell past the grid, which has no width there.
            100.0 - start,
            90.0,
            100.0 - end,
            0.0,
        ]
    );
    // Cells that share their borders are as wide as their columns.
    assert_eq!(
        widths(r#"w:w="0" w:type="dxa""#),
        [
            100.0, 100.0, 100.0, 100.0, 300.0, 300.0, 100.0, 100.0, 100.0, 100.0, 0.0
        ]
    );
}

#[test]
fn spans_a_rule_across_a_cell_of_a_joined_table_as_the_first_table_sets_its_cells_apart() {
    // The rows of a table that follows another with nothing between them take its spacing and
    // stand in its outline: so a rule there is as wide as one in the first, whatever the
    // spacing and the borders of its own table are.
    let widths = |first: &str, second: &str| -> Vec<f64> {
        let table = |properties: &str| {
            format!(
                r#"<w:tbl><w:tblPr>{properties}<w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl>"#,
                rule("width:0;height:1pt", "")
            )
        };
        let body = format!("{}{}<w:p/>{SECTION}", table(first), table(second));
        let translation = translate(&open(&body));
        let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
            panic!("a table first");
        };
        table
            .rows()
            .iter()
            .flat_map(|row| row.cells())
            .map(|cell| {
                let ir::Block::Paragraph(paragraph) = &cell.blocks()[0] else {
                    panic!("a paragraph");
                };
                (shape(&paragraph.inlines()[0]).1.width().0 * 1e6).round() / 1e6
            })
            .collect()
    };
    let apart = r#"<w:tblCellSpacing w:w="100" w:type="dxa"/><w:tblBorders><w:left w:val="single" w:sz="8"/></w:tblBorders>"#;
    assert_eq!(widths(apart, ""), [100.0 - 21.0, 100.0 - 21.0]);
    assert_eq!(widths("", apart), [100.0, 100.0]);
}

#[test]
fn gives_a_rule_the_room_of_its_cell_or_text_box_and_the_width_of_the_section_s_text() {
    let cell = format!(
        r#"<w:tbl><w:tblPr><w:tblCellMar><w:left w:w="100" w:type="dxa"/><w:right w:w="140" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="1440"/><w:gridCol w:w="2880"/><w:gridCol w:w="720"/></w:tblGrid><w:tr><w:trPr><w:gridBefore w:val="1"/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p>{}</w:p></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:tcMar><w:left w:w="0" w:type="dxa"/></w:tcMar></w:tcPr><w:p>{}</w:p></w:tc><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>"#,
        rule("width:0;height:1pt", ""),
        rule("width:0;height:1pt", ""),
    );
    let text_box = format!(
        r#"<w:p>{}</w:p>"#,
        pict(&format!(
            r#"<v:shape style="width:200pt;height:50pt" stroked="f"><v:textbox inset="10pt,0,5pt,0"><w:txbxContent><w:p>{}</w:p></w:txbxContent></v:textbox></v:shape>"#,
            r#"<w:r><w:pict><v:rect style="width:0;height:1pt" o:hr="t"/></w:pict></w:r>"#
        ))
    );
    let body = format!(
        "{cell}{text_box}<w:p>{}</w:p>{SECTION}",
        rule("width:0;height:1pt", "")
    );
    let translation = translate(&open_2013(&body));
    let blocks = translation.document().sections()[0].blocks();
    let width = |inline: &ir::Inline| shape(inline).1.width().0;
    let ir::Block::Table(table) = &blocks[0] else {
        panic!("a table first");
    };
    let in_cell = |row: usize| -> f64 {
        let ir::Block::Paragraph(paragraph) = &table.rows()[row].cells()[0].blocks()[0] else {
            panic!("a paragraph");
        };
        // As wide as the section's text (#803), in the room of the cell.
        assert!((width(&paragraph.inlines()[0]) - 451.3).abs() < 1e-9);
        room(&paragraph.inlines()[0])
    };
    // Its grid columns after the one before it, 144 and 36 pt, less the table's margins of
    // 5 and 7 pt; in the first column, 72 pt, less the cell's own left margin of 0 and the
    // table's right one.
    assert!(
        (in_cell(0) - (180.0 - 5.0 - 7.0)).abs() < 1e-9,
        "{}",
        in_cell(0)
    );
    assert!((in_cell(1) - (72.0 - 7.0)).abs() < 1e-9, "{}", in_cell(1));
    // In the box as wide as the section's text too, in the room of 200 pt less its insets.
    let ir::Block::Paragraph(holder) = &blocks[1] else {
        panic!("a paragraph holding the box");
    };
    let ir::ObjectContent::TextBox(text_box) = (match &holder.inlines()[0] {
        ir::Inline::Object(object) => object.content(),
        other => panic!("a box in the line: {other:?}"),
    }) else {
        panic!("a text box");
    };
    let ir::Block::Paragraph(inside) = &text_box.blocks()[0] else {
        panic!("a paragraph in the box");
    };
    assert!((width(&inside.inlines()[0]) - 451.3).abs() < 1e-9);
    assert!((room(&inside.inlines()[0]) - 185.0).abs() < 1e-9);
    // After the box, the section's text again.
    let ir::Block::Paragraph(after) = &blocks[2] else {
        panic!("a paragraph after the box");
    };
    assert!((width(&after.inlines()[0]) - 451.3).abs() < 1e-9);
    assert!((room(&after.inlines()[0]) - 451.3).abs() < 1e-9);
}

#[test]
fn spans_a_rule_in_a_note_across_the_section_wherever_its_reference_is() {
    let body = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="2880"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:tc></w:tr></w:tbl><w:p>{}</w:p>{SECTION}"#,
        rule("width:0;height:1pt", "")
    );
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1"><w:p>{}</w:p></w:footnote></w:footnotes>"#,
        rule("width:0;height:1pt", "")
    );
    let document = with_parts_2013(&body, &[("footnotes", "footnotes.xml", footnotes)]);
    let translation = translate(&document);
    let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a table first");
    };
    let ir::Block::Paragraph(holder) = &table.rows()[0].cells()[0].blocks()[0] else {
        panic!("a paragraph in the cell");
    };
    let Some(ir::Inline::NoteReference { note, .. }) = holder.inlines().first() else {
        panic!("a note reference: {:?}", holder.inlines());
    };
    let note = translation.document().note(*note).unwrap();
    let ir::Block::Paragraph(paragraph) = &note.blocks()[0] else {
        panic!("a paragraph in the note");
    };
    // Not the cell's 144 pt less its margins.
    assert!((shape(&paragraph.inlines()[0]).1.width().0 - 451.3).abs() < 1e-9);
    // The body after the table has the section's width too.
    let ir::Block::Paragraph(after) = &translation.document().sections()[0].blocks()[1] else {
        panic!("a paragraph after the table");
    };
    assert!((shape(&after.inlines()[0]).1.width().0 - 451.3).abs() < 1e-9);
}

#[test]
fn spans_a_rule_across_its_section_s_first_column_within_its_margins_and_gutter() {
    let width = |section: &str| -> f64 {
        let body = format!("<w:p>{}</w:p>{section}", rule("width:0;height:1pt", ""));
        let translation = translate(&open_2013(&body));
        shape(&paragraphs(&translation)[0].inlines()[0]).1.width().0
    };
    let page = r#"<w:pgSz w:w="11906" w:h="16838"/>"#;
    let margins = |gutter: u32| {
        format!(
            r#"<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="{gutter}"/>"#
        )
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    // The gutter takes room from the text.
    let gutter = width(&format!("<w:sectPr>{page}{}</w:sectPr>", margins(720)));
    assert!(near(gutter, 451.3 - 36.0), "{gutter}");
    // Two columns of equal width 36 pt apart; columns of their own widths, the first's.
    let equal = width(&format!(
        r#"<w:sectPr>{page}{}<w:cols w:num="2" w:space="720"/></w:sectPr>"#,
        margins(0)
    ));
    assert!(near(equal, (451.3 - 36.0) / 2.0), "{equal}");
    let own = width(&format!(
        r#"<w:sectPr>{page}{}<w:cols w:num="2" w:equalWidth="0"><w:col w:w="2880" w:space="720"/><w:col w:w="5000"/></w:cols></w:sectPr>"#,
        margins(0)
    ));
    assert!(near(own, 144.0), "{own}");
}

#[test]
fn spans_a_rule_after_a_text_box_or_a_cell_by_its_own_place() {
    // The box's paragraph has an indent of its own, 36 pt; the rule after the box in the
    // same paragraph has none.
    let text_box = pict(&format!(
        r#"<v:shape style="width:200pt;height:50pt" stroked="f"><v:textbox inset="0,0,0,0"><w:txbxContent><w:p><w:pPr><w:ind w:left="720"/></w:pPr>{}</w:p></w:txbxContent></v:textbox></v:shape>"#,
        r#"<w:r><w:pict><v:rect style="width:0;height:1pt" o:hr="t"/></w:pict></w:r>"#
    ));
    // The rule of a cell after the first takes that cell's columns.
    let cells = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="1440"/><w:gridCol w:w="2880"/></w:tblGrid><w:tr><w:tc><w:p/></w:tc><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl>"#,
        rule("width:0;height:1pt", "")
    );
    let body = format!(
        "<w:p>{text_box}{}</w:p>{cells}{SECTION}",
        rule("width:0;height:1pt", "")
    );
    let translation = translate(&open_2013(&body));
    let blocks = translation.document().sections()[0].blocks();
    let ir::Block::Paragraph(holder) = &blocks[0] else {
        panic!("a paragraph first");
    };
    let ir::ObjectContent::TextBox(text_box) = (match &holder.inlines()[0] {
        ir::Inline::Object(object) => object.content(),
        other => panic!("a box in the line: {other:?}"),
    }) else {
        panic!("a text box");
    };
    let ir::Block::Paragraph(inside) = &text_box.blocks()[0] else {
        panic!("a paragraph in the box");
    };
    assert!((shape(&inside.inlines()[0]).1.width().0 - 415.3).abs() < 1e-9);
    assert!((room(&inside.inlines()[0]) - 164.0).abs() < 1e-9);
    assert!((shape(&holder.inlines()[1]).1.width().0 - 451.3).abs() < 1e-9);
    assert!((room(&holder.inlines()[1]) - 451.3).abs() < 1e-9);
    let ir::Block::Table(table) = &blocks[1] else {
        panic!("a table after it");
    };
    let ir::Block::Paragraph(second) = &table.rows()[0].cells()[1].blocks()[0] else {
        panic!("a paragraph in the second cell");
    };
    // As wide as the section's text, in the room of the cell: 144 pt less the
    // default margins of 5.4 pt on each side.
    assert!((shape(&second.inlines()[0]).1.width().0 - 451.3).abs() < 1e-9);
    assert!((room(&second.inlines()[0]) - (144.0 - 10.8)).abs() < 1e-9);
}

#[test]
fn finds_cell_widths_in_steps_in_proportion_to_the_grid_and_the_cells() {
    // From the review of #668: a cell's width was the sum of the grid columns it spans,
    // so 300 rows of one cell spanning 200 columns took 60,000 steps. Now the table's
    // grid is summed once and each cell takes one step.
    let grid = r#"<w:gridCol w:w="100"/>"#.repeat(200);
    let row = format!(
        r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="200"/></w:tcPr><w:p>{}</w:p></w:tc></w:tr>"#,
        rule("width:0;height:1pt", "")
    );
    let body = format!(
        "<w:tbl><w:tblGrid>{grid}</w:tblGrid>{}</w:tbl><w:p/>{SECTION}",
        row.repeat(300)
    );
    let document = open_2013(&body);
    let (translation, steps) =
        super::layout::work_of(|work| work.cell_widths, || translate(&document));
    assert!(steps <= 200 + 300, "{steps} steps");
    let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a table");
    };
    let ir::Block::Paragraph(paragraph) = &table.rows()[299].cells()[0].blocks()[0] else {
        panic!("a paragraph in the last row");
    };
    // 200 columns of 5 pt, less the default margins of 5.4 pt on each side.
    assert!((room(&paragraph.inlines()[0]) - (1000.0 - 10.8)).abs() < 1e-9);
}

#[test]
fn starts_the_cells_after_a_horizontal_merge_past_the_columns_it_covers() {
    // From the review of #668: a cell that continues a horizontal merge (w:hMerge) did
    // not move the cells after it on, so they took the wrong columns of the grid.
    let cell = |properties: &str, content: &str| {
        format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p>{content}</w:p></w:tc>")
    };
    let full = rule("width:0;height:1pt", "");
    let body = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="2000"/><w:gridCol w:w="4000"/></w:tblGrid><w:tr>{}{}{}</w:tr></w:tbl><w:p/>{SECTION}"#,
        cell(r#"<w:hMerge w:val="restart"/>"#, &full),
        cell(r#"<w:hMerge/>"#, ""),
        cell("", &full),
    );
    let translation = translate(&open_2013(&body));
    let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a table");
    };
    let cells = table.rows()[0].cells();
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[0].grid_span(), 2);
    let ir::Block::Paragraph(first) = &cells[0].blocks()[0] else {
        panic!("a paragraph in the merged cell");
    };
    // The room of the merged cell's rule is that of both its columns, 150 pt, less the
    // default margins (#683).
    assert!((room(&first.inlines()[0]) - (150.0 - 10.8)).abs() < 1e-9);
    let ir::Block::Paragraph(last) = &cells[1].blocks()[0] else {
        panic!("a paragraph in the last cell");
    };
    // The third column, 200 pt, less the default margins.
    assert!((room(&last.inlines()[0]) - (200.0 - 10.8)).abs() < 1e-9);

    // From the re-check of #668: the room of the rule in the last cell of a row of
    // `cells` over a grid of these widths in twips.
    let last_rule = |grid: &[u32], cells: &str| {
        let columns: String = grid
            .iter()
            .map(|width| format!(r#"<w:gridCol w:w="{width}"/>"#))
            .collect();
        let body = format!(
            r#"<w:tbl><w:tblGrid>{columns}</w:tblGrid><w:tr>{cells}</w:tr></w:tbl><w:p/>{SECTION}"#
        );
        let translation = translate(&open_2013(&body));
        let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
            panic!("a table");
        };
        let cells = table.rows()[0].cells();
        let ir::Block::Paragraph(last) = &cells[cells.len() - 1].blocks()[0] else {
            panic!("a paragraph in the last cell");
        };
        room(&last.inlines()[0])
    };
    // A continuing cell that spans two columns moves the next cell past both: the fourth
    // column, 300 pt.
    let width = last_rule(
        &[1000, 2000, 4000, 6000],
        &[
            cell(r#"<w:hMerge w:val="restart"/>"#, ""),
            cell(r#"<w:gridSpan w:val="2"/><w:hMerge/>"#, ""),
            cell("", &full),
        ]
        .concat(),
    );
    assert!((width - (300.0 - 10.8)).abs() < 1e-9, "{width}");
    // A cell that spans past the grid's last column ends with the grid: 150 pt.
    let width = last_rule(&[1000, 2000], &cell(r#"<w:gridSpan w:val="5"/>"#, &full));
    assert!((width - (150.0 - 10.8)).abs() < 1e-9, "{width}");
}

/// The room of the horizontal rules at full width in the cells the translation builds of
/// one row of `cells` over a grid of these widths in twips, in the order of the cells; none
/// for a cell without a rule.
fn rules_in_row(grid: &[u32], cells: &[String]) -> Vec<Option<f64>> {
    let columns: String = grid
        .iter()
        .map(|width| format!(r#"<w:gridCol w:w="{width}"/>"#))
        .collect();
    let body = format!(
        r#"<w:tbl><w:tblGrid>{columns}</w:tblGrid><w:tr>{}</w:tr></w:tbl><w:p/>{SECTION}"#,
        cells.concat()
    );
    let translation = translate(&open_2013(&body));
    let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a table");
    };
    table.rows()[0]
        .cells()
        .iter()
        .map(|cell| match cell.blocks().first() {
            // A bookmark between the cells stands in the line before the rule.
            Some(ir::Block::Paragraph(paragraph)) => paragraph
                .inlines()
                .iter()
                .find(|inline| matches!(inline, ir::Inline::Object(_)))
                .map(room),
            _ => None,
        })
        .collect()
}

/// A cell with these properties and a paragraph of this content.
fn cell_with(properties: &str, content: &str) -> String {
    format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p>{content}</w:p></w:tc>")
}

#[test]
fn gives_a_cell_merged_by_h_merge_the_text_width_of_all_its_columns() {
    // #683: a cell that starts a horizontal merge (w:hMerge) gave its blocks the text width
    // of its own columns only, as its blocks were translated before the cells that continue
    // it were read; a rule in it took that room. It takes the room of all the columns the
    // merged cell covers, as the same merge written with w:gridSpan does,
    // and the cells after it keep theirs. Columns of 50, 100, 200 and 400 pt, less the
    // default margins of 5.4 pt on each side.
    let grid = [1000, 2000, 4000, 8000];
    let full = rule("width:0;height:1pt", "");
    let restart = |content: &str| cell_with(r#"<w:hMerge w:val="restart"/>"#, content);
    let continues =
        |span: u32| cell_with(&format!(r#"<w:gridSpan w:val="{span}"/><w:hMerge/>"#), "");
    let spans =
        |span: u32, content: &str| cell_with(&format!(r#"<w:gridSpan w:val="{span}"/>"#), content);
    let plain = |content: &str| cell_with("", content);
    let text = |width: f64| Some(width - 10.8);
    let close = |found: Vec<Option<f64>>, expected: &[Option<f64>]| {
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (found, expected) in found.iter().zip(expected) {
            match (found, expected) {
                (Some(found), Some(expected)) => {
                    assert!((found - expected).abs() < 1e-9, "{found} for {expected}");
                }
                _ => assert_eq!(found, expected),
            }
        }
    };
    // Over two columns, then the third: as with w:gridSpan.
    let merged = rules_in_row(&grid, &[restart(&full), continues(1), plain(&full)]);
    let spanned = rules_in_row(&grid, &[spans(2, &full), plain(&full)]);
    close(merged, &[text(150.0), text(200.0)]);
    close(spanned, &[text(150.0), text(200.0)]);
    // Over three columns, by two continuing cells or by one that spans two, then the
    // fourth: as with w:gridSpan.
    let by_two = rules_in_row(
        &grid,
        &[restart(&full), continues(1), continues(1), plain(&full)],
    );
    let by_span = rules_in_row(&grid, &[restart(&full), continues(2), plain(&full)]);
    let spanned = rules_in_row(&grid, &[spans(3, &full), plain(&full)]);
    for found in [by_two, by_span, spanned] {
        close(found, &[text(350.0), text(400.0)]);
    }
    // A restarting cell that spans two columns itself, widened by one more.
    let wide_restart = cell_with(
        r#"<w:gridSpan w:val="2"/><w:hMerge w:val="restart"/>"#,
        &full,
    );
    close(
        rules_in_row(&grid, &[wide_restart, continues(1), plain(&full)]),
        &[text(350.0), text(400.0)],
    );
    // What is not a cell, before the merge and inside it, changes nothing.
    let bookmark = |id: u32| {
        format!(r#"<w:bookmarkStart w:id="{id}" w:name="b{id}"/><w:bookmarkEnd w:id="{id}"/>"#)
    };
    let cells = [
        bookmark(1),
        restart(&full),
        bookmark(2),
        continues(1),
        bookmark(3),
        continues(1),
        plain(&full),
    ];
    close(rules_in_row(&grid, &cells), &[text(350.0), text(400.0)]);
    // Spans that pass the largest one together: all the columns of the grid.
    close(
        rules_in_row(&grid, &[restart(&full), continues(65535), continues(65535)]),
        &[text(750.0)],
    );
    // Two merges in a row: each covers its own columns.
    close(
        rules_in_row(
            &grid,
            &[restart(&full), continues(1), restart(&full), continues(1)],
        ),
        &[text(150.0), text(600.0)],
    );
    // A cell before the merge keeps its column, and the merge starts after it.
    close(
        rules_in_row(&grid, &[plain(&full), restart(&full), continues(2)]),
        &[text(50.0), text(700.0)],
    );
    // A first cell that continues a merge starts a cell of its own, which the next
    // continuing cell widens; so does a cell that does not restart one.
    close(
        rules_in_row(&grid, &[cell_with("<w:hMerge/>", &full), continues(1)]),
        &[text(150.0)],
    );
    close(
        rules_in_row(&grid, &[plain(&full), continues(1), plain(&full)]),
        &[text(150.0), text(200.0)],
    );
}

#[test]
fn gives_a_merged_cell_all_its_columns_in_joined_and_floating_tables_too() {
    // #683, in tables that nothing separates, which become one (#701) while each row keeps
    // its own table's columns, and in one that floats. Columns of 50 and 100 pt, then of 100
    // and 200, less the default margins of 5.4 pt on each side.
    let full = format!("<w:p>{}</w:p>", rule("width:0;height:1pt", ""));
    let table = |properties: &str, [first, second]: [u32; 2]| {
        format!(
            r#"<w:tbl><w:tblPr>{properties}</w:tblPr><w:tblGrid><w:gridCol w:w="{first}"/><w:gridCol w:w="{second}"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr>{full}</w:tc><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#
        )
    };
    let floating = r#"<w:tblpPr w:vertAnchor="page" w:tblpX="100" w:tblpY="200"/>"#;
    let body = format!(
        "{}{}<w:p/>{}<w:p/>{SECTION}",
        table("", [1000, 2000]),
        table("", [2000, 4000]),
        table(floating, [2000, 4000]),
    );
    let translation = translate(&open_2013(&body));
    let blocks = translation.document().sections()[0].blocks();
    let [
        ir::Block::Table(joined),
        ir::Block::Paragraph(_),
        ir::Block::Table(floats),
        ir::Block::Paragraph(_),
    ] = blocks
    else {
        panic!("a table, a paragraph, a table and a paragraph: {blocks:?}");
    };
    assert!(joined.props().position().is_none() && floats.props().position().is_some());
    let rooms = |table: &ir::Table| -> Vec<f64> {
        let cells = table.rows().iter().map(|row| {
            assert_eq!(row.cells().len(), 1);
            &row.cells()[0].blocks()[0]
        });
        cells
            .map(|block| {
                let [width, left, right] = rule_in(block);
                assert!((width - 451.3).abs() < 1e-9);
                left + width + right
            })
            .collect()
    };
    for (found, expected) in [
        (rooms(joined), vec![139.2, 289.2]),
        (rooms(floats), vec![289.2]),
    ] {
        assert_eq!(found.len(), expected.len());
        for (found, expected) in found.iter().zip(expected) {
            assert!((found - expected).abs() < 1e-9, "{found} for {expected}");
        }
    }
}

#[test]
fn finds_the_width_of_a_cell_merged_by_h_merge_in_one_step() {
    // #683: the cells of a row are read ahead once for their w:hMerge and w:gridSpan, and
    // a merged cell's width is found in one step, however many cells continue it: 100 rows
    // of a cell merged over 100 columns by 99 continuing cells take a step for each column
    // of the grid and one for each merged cell.
    let grid = r#"<w:gridCol w:w="100"/>"#.repeat(100);
    let row = format!(
        r#"<w:tr>{}{}</w:tr>"#,
        cell_with(
            r#"<w:hMerge w:val="restart"/>"#,
            &rule("width:0;height:1pt", "")
        ),
        cell_with("<w:hMerge/>", "").repeat(99)
    );
    let body = format!(
        "<w:tbl><w:tblGrid>{grid}</w:tblGrid>{}</w:tbl><w:p/>{SECTION}",
        row.repeat(100)
    );
    let document = open_2013(&body);
    let (translation, steps) =
        super::layout::work_of(|work| work.cell_widths, || translate(&document));
    assert!(steps <= 100 + 100, "{steps} steps");
    let ir::Block::Table(table) = &translation.document().sections()[0].blocks()[0] else {
        panic!("a table");
    };
    let cells = table.rows()[99].cells();
    assert_eq!((cells.len(), cells[0].grid_span()), (1, 100));
    let ir::Block::Paragraph(paragraph) = &cells[0].blocks()[0] else {
        panic!("a paragraph in the last row");
    };
    // 100 columns of 5 pt, less the default margins of 5.4 pt on each side.
    assert!((room(&paragraph.inlines()[0]) - (500.0 - 10.8)).abs() < 1e-9);
}

/// The width of the rule that is all the paragraph `block` holds, and what is left free, or
/// sticks out where negative, at its left and its right.
fn rule_in(block: &ir::Block) -> [f64; 3] {
    let ir::Block::Paragraph(paragraph) = block else {
        panic!("a paragraph");
    };
    let [ir::Inline::Object(object)] = paragraph.inlines() else {
        panic!("one object: {:?}", paragraph.inlines());
    };
    let extent = object.effect_extent();
    [
        shape(&paragraph.inlines()[0]).1.width().0,
        extent.left().0,
        extent.right().0,
    ]
}

/// The blocks of the first cell of the table `block`.
fn first_cell(block: &ir::Block) -> &[ir::Block] {
    let ir::Block::Table(table) = block else {
        panic!("a table");
    };
    table.rows()[0].cells()[0].blocks()
}

/// A table of one cell `width` twips wide that holds `content`, blocks.
fn table_of(width: u32, content: &str) -> String {
    format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="{width}"/></w:tblGrid><w:tr><w:tc>{content}</w:tc></w:tr></w:tbl>"#
    )
}

#[track_caller]
fn assert_rule(found: [f64; 3], expected: [f64; 3]) {
    let near = found
        .iter()
        .zip(expected)
        .all(|(found, expected)| (found - expected).abs() < 1e-9);
    assert!(near, "{found:?} for {expected:?}");
}

/// A rule's style, its attributes and its paragraph's properties; its width, and what is
/// left free, or sticks out where negative, at its left and its right.
type RuleCase = (&'static str, &'static str, &'static str, [f64; 3]);

const FULL: &str = "width:0;height:1pt";
const LEFT: &str = r#"o:hralign="left""#;
const CENTRE: &str = r#"o:hralign="center""#;
const RIGHT: &str = r#"o:hralign="right""#;
const INDENTED: &str = r#"<w:pPr><w:ind w:left="720" w:right="360"/></w:pPr>"#;

#[test]
fn makes_a_rule_in_a_table_cell_as_wide_as_the_section_s_text_and_aligns_it_on_the_cell() {
    // #803: a rule without a width of its own was as wide as its cell. Word's reference of
    // word-rules/E-rule-cell-width.docx makes it as wide as the section's text, 451.3 pt
    // here, and aligns it in the cell. This one has room for 133.2 pt: 144 pt less the
    // default margins of 5.4 pt on each side.
    let cases: &[RuleCase] = &[
        (FULL, CENTRE, "", [451.3, -159.05, -159.05]),
        (FULL, RIGHT, "", [451.3, -318.1, 0.0]),
        (FULL, LEFT, "", [451.3, 0.0, -318.1]),
        (FULL, "", "", [451.3, 0.0, -318.1]),
        // Between the paragraph's indents, 54 pt less on both, as in case 75.
        (FULL, CENTRE, INDENTED, [397.3, -159.05, -159.05]),
        (FULL, RIGHT, INDENTED, [397.3, -318.1, 0.0]),
        // Half and a tenth of that width.
        (
            FULL,
            r#"o:hrpct="500" o:hralign="center""#,
            "",
            [225.65, -46.225, -46.225],
        ),
        (
            FULL,
            r#"o:hrpct="100" o:hralign="right""#,
            "",
            [45.13, 88.07, 0.0],
        ),
        // Half of what the indents leave.
        (
            FULL,
            r#"o:hrpct="500" o:hralign="left""#,
            INDENTED,
            [198.65, 0.0, -119.45],
        ),
    ];
    for (style, attributes, properties, expected) in cases {
        let cell = format!("<w:p>{properties}{}</w:p>", rule(style, attributes));
        let translation = translate(&open_2013(&format!(
            "{}<w:p/>{SECTION}",
            table_of(2880, &cell)
        )));
        let blocks = translation.document().sections()[0].blocks();
        assert_rule(rule_in(&first_cell(&blocks[0])[0]), *expected);
    }
    // A cell wider than the text: 600 pt, with room for 589.2.
    let centred = format!("<w:p>{}</w:p>", rule(FULL, CENTRE));
    let translation = translate(&open_2013(&format!(
        "{}<w:p/>{SECTION}",
        table_of(12000, &centred)
    )));
    let blocks = translation.document().sections()[0].blocks();
    assert_rule(rule_in(&first_cell(&blocks[0])[0]), [451.3, 68.95, 68.95]);
}

#[test]
fn makes_a_rule_in_a_table_cell_as_wide_as_the_cell_before_word_2013() {
    // LibreOffice's tdf97648_relativeWidth.docx, written by Word without a compatibility mode,
    // has 76.9 pt for a rule of 75 % in a cell of 2267 twips: 75 % of 113.35 pt less the
    // default margins of 5.4 pt on each side.
    let rules = [
        (FULL, r#"o:hrpct="750" o:hralign="center""#, 0.75),
        (FULL, CENTRE, 1.0),
        ("width:60pt;height:1pt", CENTRE, 1.0),
    ];
    let mode = |mode: u32| {
        format!(
            r#"<w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="{mode}"/></w:compat>"#
        )
    };
    let older = [String::new(), mode(11), mode(12), mode(14)];
    for (settings, room) in older
        .iter()
        .map(|settings| (settings, 102.55))
        .chain([(&mode(15), 451.3)])
    {
        let settings = format!(r#"<w:settings xmlns:w="{W}">{settings}</w:settings>"#);
        for (style, attributes, share) in rules {
            let paragraph = format!("<w:p>{}</w:p>", rule(style, attributes));
            let document = with_parts(
                &format!("{}{paragraph}{SECTION}", table_of(2267, &paragraph)),
                &[("settings", "settings.xml", settings.clone())],
            );
            let translation = translate(&document);
            let blocks = translation.document().sections()[0].blocks();
            let width = room * share;
            let side = (102.55 - width) / 2.0;
            assert_rule(rule_in(&first_cell(&blocks[0])[0]), [width, side, side]);
            // In the body as in later modes.
            let width = 451.3 * share;
            let side = (451.3 - width) / 2.0;
            assert_rule(rule_in(&blocks[1]), [width, side, side]);
            // Between the paragraph's indents, 54 pt less on both.
            let indented = format!("<w:p>{INDENTED}{}</w:p>", rule(style, attributes));
            let document = with_parts(
                &format!("{}<w:p/>{SECTION}", table_of(2267, &indented)),
                &[("settings", "settings.xml", settings.clone())],
            );
            let translation = translate(&document);
            let blocks = translation.document().sections()[0].blocks();
            let width = (room - 54.0) * share;
            let side = (48.55 - width) / 2.0;
            assert_rule(rule_in(&first_cell(&blocks[0])[0]), [width, side, side]);
        }
    }
}

#[test]
fn says_how_a_rule_follows_the_room_the_borders_of_its_cell_leave() {
    // The layout knows how far the borders of a cell reach into it: a rule keeps its place in
    // the room they leave, and before Word 2013 its share of it, unless it has a width of its
    // own; from Word 2013 on it follows the text of its section.
    let mode = |mode: u32| {
        format!(
            r#"<w:settings xmlns:w="{W}"><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="{mode}"/></w:compat></w:settings>"#
        )
    };
    let own = |align: &str| format!(r#"o:hrpct="0" {align}"#);
    use ir::AnchorHorizontalAlign::{Center, Left, Right};
    use ir::LineRoomWidth::{Own, Room, Section};
    for (version, follows) in [(12, Room), (14, Room), (15, Section)] {
        for (attributes, alignment, follows) in [
            (CENTRE.to_owned(), Center, follows),
            (RIGHT.to_owned(), Right, follows),
            (LEFT.to_owned(), Left, follows),
            (String::new(), Left, follows),
            (
                r#"o:hrpct="500" o:hralign="right""#.to_owned(),
                Right,
                follows,
            ),
            (own(CENTRE), Center, Own),
        ] {
            let paragraph = format!("<w:p>{}</w:p>", rule("width:60pt;height:1pt", &attributes));
            let document = with_parts(
                &format!("{}<w:p/>{SECTION}", table_of(2880, &paragraph)),
                &[("settings", "settings.xml", mode(version))],
            );
            let translation = translate(&document);
            let blocks = translation.document().sections()[0].blocks();
            let ir::Block::Paragraph(paragraph) = &first_cell(&blocks[0])[0] else {
                panic!("a paragraph");
            };
            let [ir::Inline::Object(object)] = paragraph.inlines() else {
                panic!("one object: {:?}", paragraph.inlines());
            };
            let expected = ir::LineRoom::default()
                .with_alignment(alignment)
                .with_width(follows);
            assert_eq!(object.line_room(), Some(expected), "{version} {attributes}");
        }
    }
}

#[test]
fn takes_the_width_in_a_rule_s_style_only_beside_a_share_of_0() {
    // Word's reference of word-rules/E-rule-cell-width.docx makes rules of 60, 100 and
    // 300 pt without a share as wide as the text (cases 04, 05, 73 and 74). Hypotheses until
    // Word draws word-rules/E-rule-attributes.docx: beside a share the width changes nothing
    // either, and it counts beside an o:hrpct of 0, which Word writes for a rule given a
    // width of its own.
    let own = |align: &str| format!(r#"o:hrpct="0" {align}"#);
    let half = format!(r#"o:hrpct="500" {CENTRE}"#);
    let wrong = format!(r#"o:hrpct="-1" {CENTRE}"#);
    let (centre, right, left) = (own(CENTRE), own(RIGHT), own(LEFT));
    // Style and attributes; the rule in the body, 451.3 pt wide, and in a cell with room for
    // 133.2 pt.
    let cases: &[(&str, &str, [f64; 3], [f64; 3])] = &[
        (
            "width:60pt;height:1pt",
            CENTRE,
            [451.3, 0.0, 0.0],
            [451.3, -159.05, -159.05],
        ),
        (
            "width:300pt;height:1pt",
            RIGHT,
            [451.3, 0.0, 0.0],
            [451.3, -318.1, 0.0],
        ),
        (
            "width:100pt;height:1pt",
            &half,
            [225.65, 112.825, 112.825],
            [225.65, -46.225, -46.225],
        ),
        // A share that is no number of at least 0 is none.
        (
            "width:60pt;height:1pt",
            &wrong,
            [451.3, 0.0, 0.0],
            [451.3, -159.05, -159.05],
        ),
        // Widths of its own, aligned and sticking out as other rules are.
        (
            "width:60pt;height:1pt",
            &centre,
            [60.0, 195.65, 195.65],
            [60.0, 36.6, 36.6],
        ),
        (
            "width:300pt;height:1pt",
            &centre,
            [300.0, 75.65, 75.65],
            [300.0, -83.4, -83.4],
        ),
        (
            "width:300pt;height:1pt",
            &right,
            [300.0, 151.3, 0.0],
            [300.0, -166.8, 0.0],
        ),
        (
            "width:500pt;height:1pt",
            &left,
            [500.0, 0.0, -48.7],
            [500.0, 0.0, -366.8],
        ),
        // A share of 0 without a width: all of the text's.
        (FULL, &centre, [451.3, 0.0, 0.0], [451.3, -159.05, -159.05]),
    ];
    for (style, attributes, in_body, in_cell) in cases {
        let paragraph = format!("<w:p>{}</w:p>", rule(style, attributes));
        let body = format!("{}{paragraph}{SECTION}", table_of(2880, &paragraph));
        let translation = translate(&open_2013(&body));
        let blocks = translation.document().sections()[0].blocks();
        assert_rule(rule_in(&first_cell(&blocks[0])[0]), *in_cell);
        assert_rule(rule_in(&blocks[1]), *in_body);
    }
}

#[test]
fn makes_a_rule_as_wide_as_the_section_s_column_in_nested_tables_notes_headers_and_text_boxes() {
    // #803, for rules that stand in something else than the page's only text column.
    let centred = format!("<w:p>{}</w:p>", rule(FULL, CENTRE));
    let small = table_of(2880, &centred);
    // Two columns of (451.3 - 36) / 2 pt, as in case 79 of word-rules/E-rule-cell-width.docx.
    // A table in a cell of 288 pt stands in the same column as the table around it, and so
    // does the paragraph after it in that cell.
    let columns = SECTION.replace(
        "</w:sectPr>",
        r#"<w:cols w:num="2" w:space="720"/></w:sectPr>"#,
    );
    assert_ne!(columns, SECTION);
    let outer = table_of(5760, &format!("{small}{centred}"));
    let body = format!(r#"{outer}<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>{columns}"#);
    // Hypothesis: a rule in a note is as wide as one in the body, the section's first column.
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{small}<w:p/></w:footnote></w:footnotes>"#
    );
    let document = with_parts_2013(&body, &[("footnotes", "footnotes.xml", footnotes)]);
    let translation = translate(&document);
    let blocks = translation.document().sections()[0].blocks();
    let cell = first_cell(&blocks[0]);
    let column = (451.3 - 36.0) / 2.0;
    let sides = |room: f64| (room - column) / 2.0;
    assert_rule(
        rule_in(&first_cell(&cell[0])[0]),
        [column, sides(133.2), sides(133.2)],
    );
    assert_rule(rule_in(&cell[1]), [column, sides(277.2), sides(277.2)]);
    let ir::Block::Paragraph(holder) = &blocks[1] else {
        panic!("a paragraph with the reference");
    };
    let Some(ir::Inline::NoteReference { note, .. }) = holder.inlines().first() else {
        panic!("a note reference: {:?}", holder.inlines());
    };
    let note = translation.document().note(*note).unwrap();
    assert_rule(
        rule_in(&first_cell(&note.blocks()[0])[0]),
        [column, sides(133.2), sides(133.2)],
    );

    // A header, as in cases 58 to 67.
    let section = SECTION.replace(
        "<w:sectPr>",
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId0"/>"#,
    );
    let header = format!(r#"<w:hdr xmlns:w="{W}">{small}{centred}</w:hdr>"#);
    let document = with_parts_2013(
        &format!("<w:p/>{section}"),
        &[("header", "header.xml", header)],
    );
    let translation = translate(&document);
    let header = translation.document().sections()[0].headers().primary();
    assert_rule(
        rule_in(&first_cell(&header[0])[0]),
        [451.3, -159.05, -159.05],
    );
    assert_rule(rule_in(&header[1]), [451.3, 0.0, 0.0]);

    // A text box in a cell, 200 pt wide less its insets of 15: rules in it, and one of a
    // table in it, as in case 76. After the box, in the same cell, the cell's room again.
    let right = format!("<w:p>{}</w:p>", rule(FULL, RIGHT));
    let left = format!("<w:p>{}</w:p>", rule(FULL, LEFT));
    let boxed = pict(&format!(
        r#"<v:shape style="width:200pt;height:50pt" stroked="f"><v:textbox inset="10pt,0,5pt,0"><w:txbxContent>{centred}{small}{right}{left}</w:txbxContent></v:textbox></v:shape>"#
    ));
    let cell = format!("<w:p>{boxed}</w:p>{centred}");
    let translation = translate(&open_2013(&format!(
        "{}<w:p/>{SECTION}",
        table_of(5760, &cell)
    )));
    let blocks = translation.document().sections()[0].blocks();
    let cell = first_cell(&blocks[0]);
    let ir::Block::Paragraph(holder) = &cell[0] else {
        panic!("a paragraph holding the box");
    };
    let Some(ir::Inline::Object(object)) = holder.inlines().first() else {
        panic!("a box in the line: {:?}", holder.inlines());
    };
    let ir::ObjectContent::TextBox(text_box) = object.content() else {
        panic!("a text box");
    };
    let inside = text_box.blocks();
    assert_rule(rule_in(&inside[0]), [451.3, -133.15, -133.15]);
    assert_rule(
        rule_in(&first_cell(&inside[1])[0]),
        [451.3, -159.05, -159.05],
    );
    assert_rule(rule_in(&inside[2]), [451.3, -266.3, 0.0]);
    assert_rule(rule_in(&inside[3]), [451.3, 0.0, -266.3]);
    assert_rule(rule_in(&cell[1]), [451.3, -87.05, -87.05]);
}

#[test]
fn keeps_the_width_of_a_cell_after_a_note_referred_to_in_it() {
    // A note is as wide as the section's text; the rule in the paragraph after its
    // reference stands in the cell again.
    let centred = format!(
        "<w:p>{}</w:p>",
        rule("width:0;height:1pt", r#"o:hralign="center""#)
    );
    let cell = format!(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>{centred}"#);
    let footnotes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{centred}</w:footnote></w:footnotes>"#
    );
    let document = with_parts_2013(
        &format!("{}<w:p/>{SECTION}", table_of(2880, &cell)),
        &[("footnotes", "footnotes.xml", footnotes)],
    );
    let translation = translate(&document);
    let blocks = first_cell(&translation.document().sections()[0].blocks()[0]);
    let ir::Block::Paragraph(reference) = &blocks[0] else {
        panic!("a paragraph with the reference");
    };
    let Some(ir::Inline::NoteReference { note, .. }) = reference.inlines().first() else {
        panic!("a note reference: {:?}", reference.inlines());
    };
    let note = translation.document().note(*note).unwrap();
    assert_rule(rule_in(&note.blocks()[0]), [451.3, 0.0, 0.0]);
    assert_rule(rule_in(&blocks[1]), [451.3, -159.05, -159.05]);
}
