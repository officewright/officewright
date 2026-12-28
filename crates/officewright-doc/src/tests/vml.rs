//! VML drawings: pictures in the line and floating, and their images.

use super::drawing::{images_package, inline_picture, reported, with_images};
use super::*;

/// The namespaces a `w:pict` of the tests declares.
const VML_NAMESPACES: &str = r#"xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word""#;

/// A run with a VML drawing of `content`.
pub(super) fn pict(content: &str) -> String {
    format!(r#"<w:r><w:pict {VML_NAMESPACES}>{content}</w:pict></w:r>"#)
}

/// A run with a VML picture of the image of relationship `id`, with this `style`, these
/// attributes of `v:shape` and of `v:imagedata`, and these children of `v:shape` after
/// its `v:imagedata`. Like Word's, it has a `v:shapetype` first.
pub(super) fn vml_picture(
    id: &str,
    style: &str,
    shape: &str,
    data: &str,
    children: &str,
) -> String {
    pict(&format!(
        r##"<v:shapetype id="_x0000_t75" coordsize="21600,21600" o:spt="75" filled="f" stroked="f"><v:path o:connecttype="rect"/></v:shapetype><v:shape id="_x0000_i1025" type="#_x0000_t75" style="{style}" {shape}><v:imagedata r:id="{id}" o:title="" {data}/>{children}</v:shape>"##
    ))
}

/// A run with a VML picture in the line, 144 by 72 pt, turned and mirrored, cropped by
/// both forms of ST_Fraction.
pub(super) fn inline_vml_picture(id: &str) -> String {
    vml_picture(
        id,
        "width:144pt;height:72pt;rotation:-90;flip:x",
        "",
        r#"cropleft="6554f" cropbottom="-.05""#,
        "",
    )
}

/// A run with a floating VML picture, 100 by 40 pt: on the right of the page (its
/// offsets are ignored), 10 pt above the top margin, behind the text, with square
/// wrapping, not laid out in a cell.
pub(super) fn floating_vml_picture(id: &str) -> String {
    vml_picture(
        id,
        "position:absolute;margin-left:10pt;left:5pt;margin-top:-12pt;top:2pt;width:100pt;height:40pt;z-index:-251658240;mso-position-horizontal:right;mso-position-horizontal-relative:page;mso-position-vertical:absolute;mso-position-vertical-relative:top-margin-area;mso-wrap-distance-left:0;mso-wrap-distance-bottom:3pt",
        r#"o:allowincell="f""#,
        "",
        r#"<w10:wrap type="square" anchorx="page"/>"#,
    )
}

/// A run with a floating VML picture that writes nothing it may leave out.
pub(super) fn bare_floating_vml_picture(id: &str) -> String {
    vml_picture(id, "position:absolute;width:1pt;height:2pt", "", "", "")
}

/// The VML drawings of the body's runs, in order.
fn vml_drawings(document: &Document) -> Vec<VmlDrawing<'_>> {
    super::format::paragraphs(document)
        .into_iter()
        .flat_map(|paragraph| paragraph.runs())
        .flat_map(|run| run.content())
        .filter_map(|item| match item {
            RunContent::VmlDrawing(drawing) => Some(drawing),
            _ => None,
        })
        .collect()
}

#[test]
fn reads_a_vml_crop_that_cuts_nothing_off_as_none() {
    let crop = |data: &str| {
        let picture = vml_picture("rIdPng", "width:144pt;height:72pt", "", data, "");
        let document = with_images(&format!("<w:p>{picture}</w:p>"));
        vml_drawings(&document)[0].picture().unwrap().crop()
    };
    for nothing in [
        "",
        r#"cropleft="0""#,
        r#"cropleft="0f" croptop="0" cropright="0f" cropbottom="0""#,
    ] {
        assert_eq!(crop(nothing), None, "{nothing}");
    }
    for side in ["cropleft", "croptop", "cropright", "cropbottom"] {
        let one = format!(r#"{side}="1f""#);
        assert!(crop(&one).is_some(), "{one}");
    }
}

#[test]
fn reads_vml_pictures_in_the_line_and_floating() {
    let body = format!(
        "<w:p>{}{}{}</w:p>",
        inline_vml_picture("rIdPng"),
        floating_vml_picture("rIdJpeg"),
        bare_floating_vml_picture("rIdPng"),
    );
    let document = with_images(&body);
    let drawings = vml_drawings(&document);
    assert_eq!(drawings.len(), 3);

    let inline = drawings[0].picture().unwrap();
    assert_eq!(
        (inline.width(), inline.height()),
        (Some(Pt(144.0)), Some(Pt(72.0)))
    );
    assert_eq!(inline.anchor(), None);
    assert!(!inline.is_hidden());
    let crop = inline.crop().unwrap();
    assert_eq!(
        (crop.left(), crop.top(), crop.right(), crop.bottom()),
        (6554.0 / 65536.0, 0.0, 0.0, -0.05)
    );
    assert_eq!(inline.rotation(), -90.0);
    assert!(inline.flip_horizontal() && !inline.flip_vertical());
    let image = inline.image().unwrap();
    assert_eq!(
        (image.content_type(), image.bytes()),
        ("image/png", PNG_BYTES)
    );

    let floating = drawings[1].picture().unwrap();
    assert_eq!(
        (floating.width(), floating.height()),
        (Some(Pt(100.0)), Some(Pt(40.0)))
    );
    assert_eq!(floating.crop(), None);
    assert_eq!(floating.rotation(), 0.0);
    let anchor = floating.anchor().unwrap();
    assert_eq!(
        anchor.horizontal_reference(),
        Some(HorizontalReference::Page)
    );
    assert_eq!(
        anchor.horizontal_align(),
        Some(AnchorHorizontalAlign::Right)
    );
    // Aligned, so the offsets across are ignored; down, margin-top and top add up.
    assert_eq!(anchor.horizontal_offset(), None);
    assert_eq!(
        anchor.vertical_reference(),
        Some(VerticalReference::TopMargin)
    );
    assert_eq!(anchor.vertical_align(), None);
    assert_eq!(anchor.vertical_offset(), Some(Pt(-10.0)));
    assert_eq!(anchor.wrap(), Some(WrapKind::Square));
    assert!(anchor.behind_text());
    assert!(!anchor.layout_in_cell() && anchor.allow_overlap());
    // The relativeHeight Word writes for a picture behind the text whose VML has this
    // z-index (z-index plus 503,316,480).
    assert_eq!(anchor.z_order(), 251_658_240);
    let distances = anchor.distances();
    assert_eq!(
        (
            distances.left(),
            distances.top(),
            distances.right(),
            distances.bottom()
        ),
        (Pt(0.0), Pt(0.0), Pt(9.0), Pt(3.0))
    );
    assert_eq!(
        floating.image().unwrap().content_type(),
        "application/octet-stream"
    );

    // What a floating picture leaves out: from the column and the paragraph by 0, no
    // wrapping, in the cell, overlapping, in front of the text, 9 pt beside it.
    let bare = drawings[2].picture().unwrap().anchor().unwrap();
    assert_eq!(
        (
            bare.horizontal_reference(),
            bare.horizontal_align(),
            bare.horizontal_offset()
        ),
        (None, None, Some(Pt(0.0)))
    );
    assert_eq!(
        (
            bare.vertical_reference(),
            bare.vertical_align(),
            bare.vertical_offset()
        ),
        (None, None, Some(Pt(0.0)))
    );
    assert_eq!(bare.wrap(), None);
    assert!(bare.layout_in_cell() && bare.allow_overlap() && !bare.behind_text());
    assert_eq!(bare.z_order(), 0);
    let distances = bare.distances();
    assert_eq!(
        (
            distances.left(),
            distances.top(),
            distances.right(),
            distances.bottom()
        ),
        (Pt(9.0), Pt(0.0), Pt(9.0), Pt(0.0))
    );
    assert!(
        document.diagnostics().is_empty(),
        "{:?}",
        document.diagnostics()
    );
}

#[test]
fn reads_every_reference_and_alignment_of_a_floating_vml_picture() {
    let across = [
        ("margin", HorizontalReference::Margin),
        ("page", HorizontalReference::Page),
        ("text", HorizontalReference::Column),
        ("char", HorizontalReference::Character),
        ("left-margin-area", HorizontalReference::LeftMargin),
        ("left-margin", HorizontalReference::LeftMargin),
        ("right-margin-area", HorizontalReference::RightMargin),
        ("right-margin", HorizontalReference::RightMargin),
        ("inner-margin-area", HorizontalReference::InsideMargin),
        ("outer-margin-area", HorizontalReference::OutsideMargin),
    ];
    let down = [
        ("margin", VerticalReference::Margin),
        ("page", VerticalReference::Page),
        ("text", VerticalReference::Paragraph),
        ("line", VerticalReference::Line),
        ("top-margin-area", VerticalReference::TopMargin),
        ("top-margin", VerticalReference::TopMargin),
        ("bottom-margin-area", VerticalReference::BottomMargin),
        ("bottom-margin", VerticalReference::BottomMargin),
        ("inner-margin-area", VerticalReference::InsideMargin),
        ("outer-margin-area", VerticalReference::OutsideMargin),
    ];
    let aligned_across = [
        ("left", AnchorHorizontalAlign::Left),
        ("center", AnchorHorizontalAlign::Center),
        ("right", AnchorHorizontalAlign::Right),
        ("inside", AnchorHorizontalAlign::Inside),
        ("outside", AnchorHorizontalAlign::Outside),
    ];
    let aligned_down = [
        ("top", AnchorVerticalAlign::Top),
        ("center", AnchorVerticalAlign::Center),
        ("bottom", AnchorVerticalAlign::Bottom),
        ("inside", AnchorVerticalAlign::Inside),
        ("outside", AnchorVerticalAlign::Outside),
    ];
    let wraps = [
        ("none", WrapKind::None),
        ("square", WrapKind::Square),
        ("tight", WrapKind::Tight),
        ("through", WrapKind::Through),
        ("topAndBottom", WrapKind::TopAndBottom),
    ];
    let anchor = |style: &str, children: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            vml_picture(
                "rIdPng",
                &format!("position:absolute;width:1pt;height:1pt;{style}"),
                "",
                "",
                children
            )
        ));
        vml_drawings(&document)[0]
            .picture()
            .unwrap()
            .anchor()
            .unwrap()
    };
    for (value, reference) in across {
        let style = format!("mso-position-horizontal-relative:{value}");
        assert_eq!(anchor(&style, "").horizontal_reference(), Some(reference));
    }
    for (value, reference) in down {
        let style = format!("mso-position-vertical-relative:{value}");
        assert_eq!(anchor(&style, "").vertical_reference(), Some(reference));
    }
    for (value, align) in aligned_across {
        let style = format!("mso-position-horizontal:{value};margin-left:5pt");
        let found = anchor(&style, "");
        assert_eq!(
            (found.horizontal_align(), found.horizontal_offset()),
            (Some(align), None)
        );
    }
    for (value, align) in aligned_down {
        let style = format!("mso-position-vertical:{value};margin-top:5pt");
        let found = anchor(&style, "");
        assert_eq!(
            (found.vertical_align(), found.vertical_offset()),
            (Some(align), None)
        );
    }
    for (value, kind) in wraps {
        let wrap = format!(r#"<w10:wrap type="{value}"/>"#);
        assert_eq!(anchor("", &wrap).wrap(), Some(kind));
    }
    // Values Word does not write: no reference, no alignment, offsets as written.
    let odd = anchor(
        "mso-position-horizontal-relative:column;mso-position-vertical-relative:paragraph;mso-position-horizontal:absolute;mso-position-vertical:middle;margin-left:1in;margin-top:2pt",
        r#"<w10:wrap type="wrapSquare"/>"#,
    );
    assert_eq!(
        (
            odd.horizontal_reference(),
            odd.horizontal_align(),
            odd.horizontal_offset()
        ),
        (None, None, Some(Pt(72.0)))
    );
    assert_eq!(
        (
            odd.vertical_reference(),
            odd.vertical_align(),
            odd.vertical_offset()
        ),
        (None, None, Some(Pt(2.0)))
    );
    assert_eq!(odd.wrap(), None);
    // Overlap and cells by ST_TrueFalse; a value it does not have leaves the default.
    let flags = |value: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            vml_picture(
                "rIdPng",
                "position:absolute;width:1pt;height:1pt",
                &format!(r#"o:allowincell="{value}" o:allowoverlap="{value}""#),
                "",
                ""
            )
        ));
        let anchor = vml_drawings(&document)[0]
            .picture()
            .unwrap()
            .anchor()
            .unwrap();
        (anchor.layout_in_cell(), anchor.allow_overlap())
    };
    assert_eq!(flags("f"), (false, false));
    assert_eq!(flags("false"), (false, false));
    assert_eq!(flags("t"), (true, true));
    assert_eq!(flags("0"), (true, true));
}

#[test]
fn reads_a_vml_picture_s_sizes_turns_and_flips_only_as_word_writes_them() {
    let picture = |style: &str, data: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            vml_picture("rIdPng", style, "", data, "")
        ));
        let picture = vml_drawings(&document)[0].picture().unwrap();
        (
            picture.width(),
            picture.height(),
            picture.rotation(),
            (picture.flip_horizontal(), picture.flip_vertical()),
            picture.crop().map(|crop| crop.right()),
            picture.is_hidden(),
        )
    };
    assert_eq!(
        picture("width:2in;height:.1pt;rotation:5898240fd;flip:x y", ""),
        (
            Some(Pt(144.0)),
            Some(Pt(0.1)),
            90.0,
            (true, true),
            None,
            false
        )
    );
    assert_eq!(
        picture("flip:y x;rotation:45;width:8px", r#"cropright="0.5""#).3,
        (true, true)
    );
    assert_eq!(
        picture("width:8px;height:1cm;flip:y", r#"cropright="0.5""#),
        (
            Some(Pt(6.0)),
            Some(Pt(72.0 / 2.54)),
            0.0,
            (false, true),
            Some(0.5),
            false
        )
    );
    // A negative size, a percentage, em, auto and a bare number are no sizes; xy is no
    // flip (Word writes "x y"), and a crop that is no ST_Fraction crops nothing.
    assert_eq!(
        picture(
            "width:-1pt;height:50%;rotation:90deg;flip:xy;visibility:hidden",
            r#"cropright="10%""#
        ),
        (None, None, 0.0, (false, false), None, true)
    );
    assert_eq!(picture("width:2em;height:auto", "").0, None);
    assert_eq!(picture("width:12;height:0", "").0, None);
    assert_eq!(picture("width:12;height:0", "").1, Some(Pt(0.0)));
}

#[test]
fn shows_no_picture_for_vml_shapes_without_an_image_and_reads_missing_images() {
    let body = format!(
        "<w:p>{}{}{}{}{}{}{}</w:p>",
        // A text box, as Word writes one.
        pict(
            r#"<v:shape id="Text Box 2" style="position:absolute;width:80pt;height:14pt;z-index:251660288"><v:textbox><w:txbxContent><w:p><w:r><w:t>Boxed</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape>"#
        ),
        // A text box with a v:imagedata that names no image, as the footer of
        // LibreOffice's tdf131594.docx has (from the review of #401): Word shows no
        // picture there.
        pict(
            r##"<v:shape type="#_x0000_t202" style="position:absolute;width:144pt;height:144pt;z-index:251659264" filled="f" stroked="f"><v:imagedata o:title=""/><v:textbox><w:txbxContent><w:p/></w:txbxContent></v:textbox></v:shape>"##
        ),
        // Word takes r:id only in a document: o:relid is SpreadsheetML's.
        pict(r#"<v:shape style="width:1pt;height:1pt"><v:imagedata o:relid="rIdPng"/></v:shape>"#),
        pict(r#"<v:line from="0,0" to="10pt,0"/>"#),
        // A picture in a group is the group's, not the drawing's.
        pict(
            r#"<v:group style="width:10pt;height:10pt"><v:shape style="width:10pt;height:10pt"><v:imagedata r:id="rIdPng"/></v:shape></v:group>"#
        ),
        vml_picture("rIdGone", "width:1pt;height:1pt", "", "", ""),
        vml_picture("rIdNone", "width:1pt;height:1pt", "", "", ""),
    );
    let document = with_images(&body);
    let drawings = vml_drawings(&document);
    assert_eq!(drawings.len(), 7);
    assert!(
        drawings[..5]
            .iter()
            .all(|drawing| drawing.picture().is_none())
    );
    // A text box's content is read into the model, out of the shape it is in.
    let text_box = drawings[0].text_boxes().next().unwrap();
    let texts: Vec<String> = text_box
        .blocks()
        .map(|block| match block {
            Block::Paragraph(paragraph) => paragraph.text(),
            other => panic!("not a paragraph: {other:?}"),
        })
        .collect();
    assert_eq!(texts, ["Boxed"]);
    assert!(!drawings[0].to_xml().contains("Boxed"));
    // A picture whose image the package lacks, or whose relationship the part lacks,
    // keeps its frame.
    for drawing in &drawings[5..] {
        let picture = drawing.picture().unwrap();
        assert!(picture.image().is_none());
        assert_eq!(picture.width(), Some(Pt(1.0)));
    }
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].ends_with(
        "a picture shows the image /word/media/gone.png, which the package does not have"
    ));
    assert!(
        messages[1]
            .ends_with("a picture names the relationship rIdNone, which the part does not have")
    );
}

#[test]
fn reads_an_image_once_for_vml_and_drawingml_pictures_alike() {
    let body = format!(
        "<w:p>{}{}{}</w:p>",
        inline_vml_picture("rIdPng"),
        inline_picture("rIdPng"),
        inline_vml_picture("rIdPng"),
    );
    let document = with_images(&body);
    // The header's picture shows the same part.
    assert_eq!(document.images.len(), 1);
    let drawing = vml_drawings(&document)[0];
    let xml = drawing.to_xml();
    assert!(xml.starts_with("<w:pict"), "{xml}");
    assert!(xml.contains(r#"<v:imagedata r:id="rIdPng""#), "{xml}");
    assert!(
        xml.contains("xmlns:v=\"urn:schemas-microsoft-com:vml\""),
        "{xml}"
    );
}

#[test]
fn reads_vml_drawings_through_markup_compatibility() {
    // From the review of #401: what lies below w:pict goes through Markup Compatibility,
    // VML's namespaces understood as DrawingML's are (#312).
    let picture = inline_vml_picture("rIdPng");
    let floating = floating_vml_picture("rIdPng");
    let locked = picture.replacen(
        "<v:path ",
        r#"<o:lock v:ext="edit" aspectratio="t"/><v:path "#,
        1,
    );
    for (picture, from, to) in [
        (
            &picture,
            "<v:shapetype ",
            r#"<v:shapetype mc:MustUnderstand="w14" "#,
        ),
        (
            &picture,
            "<v:shape ",
            r#"<v:shape mc:MustUnderstand="w14" "#,
        ),
        (
            &picture,
            "<v:imagedata ",
            r#"<v:imagedata mc:MustUnderstand="w14" "#,
        ),
        (
            &floating,
            "<w10:wrap ",
            r#"<w10:wrap mc:MustUnderstand="w14" "#,
        ),
        (&locked, "<o:lock ", r#"<o:lock mc:MustUnderstand="w14" "#),
    ] {
        let body = format!("<w:p>{}</w:p>", picture.replacen(from, to, 1));
        match Document::from_bytes(images_package(&body)) {
            Err(Error::Unsupported(message)) => {
                assert!(message.contains("mc:MustUnderstand"), "{to}: {message}")
            }
            other => panic!("{to} gave {other:?}"),
        }
    }
    // A choice that requires VML is taken, one that requires a namespace not understood
    // is not.
    let alternate = |requires: &str| {
        pict(&format!(
            r#"<mc:AlternateContent><mc:Choice Requires="{requires}"><v:shape style="width:1pt;height:1pt"><v:imagedata r:id="rIdPng"/></v:shape></mc:Choice><mc:Fallback><v:shape style="width:2pt;height:2pt"><v:imagedata r:id="rIdJpeg"/></v:shape></mc:Fallback></mc:AlternateContent>"#
        ))
    };
    let shown = |requires: &str| {
        let document = with_images(&format!("<w:p>{}</w:p>", alternate(requires)));
        let picture = vml_drawings(&document)[0].picture().unwrap();
        (
            picture.width(),
            picture.image().map(|image| image.content_type().to_owned()),
        )
    };
    assert_eq!(shown("v"), (Some(Pt(1.0)), Some("image/png".to_owned())));
    assert_eq!(
        shown("w14"),
        (Some(Pt(2.0)), Some("application/octet-stream".to_owned()))
    );
}

#[test]
fn takes_a_floating_vml_picture_s_bases_from_its_wrap_when_its_style_names_none() {
    // From the review of #401: Word 2007 wrote a picture's bases in w10:wrap's anchorx and
    // anchory only, as LibreOffice's n764005.docx (a page-size picture in a header) has;
    // read from the column and the paragraph instead, that picture moved 72 pt right and
    // 36 pt down.
    let references = |style: &str, wrap: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            vml_picture(
                "rIdPng",
                &format!("position:absolute;width:1pt;height:1pt;{style}"),
                "",
                "",
                wrap
            )
        ));
        let anchor = vml_drawings(&document)[0]
            .picture()
            .unwrap()
            .anchor()
            .unwrap();
        (anchor.horizontal_reference(), anchor.vertical_reference())
    };
    assert_eq!(
        references("", r#"<w10:wrap anchorx="page" anchory="page"/>"#),
        (
            Some(HorizontalReference::Page),
            Some(VerticalReference::Page)
        )
    );
    assert_eq!(
        references(
            "",
            r#"<w10:wrap type="none" anchorx="margin" anchory="margin"/>"#
        ),
        (
            Some(HorizontalReference::Margin),
            Some(VerticalReference::Margin)
        )
    );
    // Office does not take char or line there (MS-OI29500, Part 4, §19.3.3.3(a),
    // §19.3.3.4(a), from the review of #401), nor the style's margin areas: the bases are
    // then text's, the default.
    for wrap in [
        r#"<w10:wrap anchorx="char" anchory="line"/>"#,
        r#"<w10:wrap anchorx="left-margin-area" anchory="top-margin-area"/>"#,
    ] {
        assert_eq!(references("", wrap), (None, None), "{wrap}");
    }
    assert_eq!(
        references("", r#"<w10:wrap anchorx="text" anchory="text"/>"#),
        (
            Some(HorizontalReference::Column),
            Some(VerticalReference::Paragraph)
        )
    );
    // The style's bases come first; with neither, the column and the paragraph, Office's
    // default text, are taken by the layout.
    assert_eq!(
        references(
            "mso-position-horizontal-relative:margin;mso-position-vertical-relative:line",
            r#"<w10:wrap anchorx="page" anchory="page"/>"#
        ),
        (
            Some(HorizontalReference::Margin),
            Some(VerticalReference::Line)
        )
    );
    assert_eq!(references("", "<w10:wrap/>"), (None, None));
    assert_eq!(references("", ""), (None, None));
}

#[test]
fn holds_offsets_that_add_up_past_a_coordinate_s_range_within_it() {
    // From the review of #401: margin-left and left are each within ST_Coordinate's
    // range, and so is the offset they add up to.
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        vml_picture(
            "rIdPng",
            "position:absolute;width:1pt;height:1pt;margin-left:2147483647pt;left:1pt;margin-top:-2147483647pt;top:-1pt",
            "",
            "",
            ""
        )
    ));
    let anchor = vml_drawings(&document)[0]
        .picture()
        .unwrap()
        .anchor()
        .unwrap();
    assert_eq!(anchor.horizontal_offset(), Some(Pt(2_147_483_647.0)));
    assert_eq!(anchor.vertical_offset(), Some(Pt(-2_147_483_647.0)));
}

/// A run with an embedded object of `content`, with the original size Word writes.
pub(super) fn object(content: &str) -> String {
    format!(
        r#"<w:r><w:object {VML_NAMESPACES} w:dxaOrig="1440" w:dyaOrig="720">{content}</w:object></w:r>"#
    )
}

/// A run with an embedded object as Word writes one: a preview of the image of
/// relationship `id` with this `style`, after a shape type and before the object's data.
pub(super) fn object_preview(id: &str, style: &str) -> String {
    object(&format!(
        r##"<v:shapetype id="_x0000_t75" coordsize="21600,21600" o:spt="75" filled="f" stroked="f"><v:path o:connecttype="rect"/></v:shapetype><v:shape id="_x0000_i1025" type="#_x0000_t75" style="{style}" o:ole=""><v:imagedata r:id="{id}" o:title=""/></v:shape><o:OLEObject Type="Embed" ProgID="Equation.3" ShapeID="_x0000_i1025" DrawAspect="Content" ObjectID="_1000000001" r:id="rIdOle"/>"##
    ))
}

/// The embedded objects of the body's runs, in order.
fn objects(document: &Document) -> Vec<EmbeddedObject<'_>> {
    super::format::paragraphs(document)
        .into_iter()
        .flat_map(|paragraph| paragraph.runs())
        .flat_map(|run| run.content())
        .filter_map(|item| match item {
            RunContent::Object(object) => Some(object),
            _ => None,
        })
        .collect()
}

#[test]
fn reads_the_preview_of_an_embedded_object() {
    // Word shows an embedded object (w:object) by its preview, a VML picture beside the
    // object's data or control; most previews in the corpora are metafiles.
    let control = object(
        r##"<v:shape id="_x0000_i1026" type="#_x0000_t75" style="width:20pt;height:10pt"><v:imagedata r:id="rIdJpeg" o:title=""/></v:shape><w:control r:id="rIdControl" w:name="CheckBox1" w:shapeid="_x0000_i1026"/>"##,
    );
    let body = format!(
        "<w:p>{}{}{}{}{}{}</w:p>",
        object_preview("rIdEmf", "width:72pt;height:36pt"),
        object_preview(
            "rIdPng",
            "position:absolute;margin-left:10pt;margin-top:20pt;width:30pt;height:40pt;z-index:1;mso-position-horizontal-relative:page;mso-position-vertical-relative:page"
        ),
        control,
        object(
            r#"<v:rect style="width:10pt;height:10pt"/><o:OLEObject Type="Embed" ProgID="Package" r:id="rIdOle"/>"#
        ),
        object(
            r#"<v:shape style="width:10pt;height:10pt"><v:imagedata o:relid="rIdPng"/></v:shape><o:OLEObject Type="Embed" ProgID="Package" r:id="rIdOle"/>"#
        ),
        // Word writes the preview of a static metafile object as a v:rect (n777345.docx;
        // from the review of #437).
        object(
            r#"<v:rect style="width:12pt;height:6pt"><v:imagedata r:id="rIdPng" o:title=""/></v:rect><o:OLEObject Type="Embed" ProgID="StaticMetafile" r:id="rIdOle"/>"#
        ),
    );
    let document = with_images(&body);
    let objects = objects(&document);
    assert_eq!(objects.len(), 6);
    let inline = objects[0].preview().unwrap();
    assert_eq!(
        (inline.width(), inline.height()),
        (Some(Pt(72.0)), Some(Pt(36.0)))
    );
    assert!(inline.anchor().is_none());
    assert_eq!(inline.image().map(Image::content_type), Some("image/x-emf"));
    // A preview may float, as any VML picture.
    let anchor = objects[1].preview().unwrap().anchor().unwrap();
    assert_eq!(
        anchor.horizontal_reference(),
        Some(HorizontalReference::Page)
    );
    assert_eq!(anchor.horizontal_offset(), Some(Pt(10.0)));
    assert_eq!(anchor.vertical_offset(), Some(Pt(20.0)));
    // A control's, whose image the object reads as well.
    let control = objects[2].preview().unwrap();
    assert_eq!(control.width(), Some(Pt(20.0)));
    assert_eq!(control.image().map(Image::bytes), Some(JPEG_BYTES));
    // A rectangle is no preview, nor is a shape whose image data names no image by r:id,
    // the only way Word takes one in a document (MS-OI29500, Part 4, §19.1.2.11(q)).
    assert!(objects[3].preview().is_none());
    assert!(objects[4].preview().is_none());
    let rect = objects[5].preview().unwrap();
    assert_eq!(
        (rect.width(), rect.height()),
        (Some(Pt(12.0)), Some(Pt(6.0)))
    );
    assert_eq!(rect.image().map(Image::bytes), Some(PNG_BYTES));
    // The object is kept as written.
    let xml = objects[0].to_xml();
    assert!(xml.starts_with("<w:object"), "{xml}");
    assert!(
        xml.contains("o:OLEObject") && xml.contains("Equation.3"),
        "{xml}"
    );
    assert!(
        document.diagnostics().is_empty(),
        "{:?}",
        document.diagnostics()
    );
}

#[test]
fn reads_embedded_objects_through_markup_compatibility() {
    // What lies below w:object goes through Markup Compatibility as what lies below
    // w:pict does: VML's namespaces are understood, others are not.
    let preview = object_preview("rIdPng", "width:1pt;height:1pt");
    let refused = preview.replacen("<v:shape ", r#"<v:shape mc:MustUnderstand="w14" "#, 1);
    match Document::from_bytes(images_package(&format!("<w:p>{refused}</w:p>"))) {
        Err(Error::Unsupported(message)) => assert!(message.contains("mc:MustUnderstand")),
        other => panic!("{other:?}"),
    }
    let shown = |requires: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            object(&format!(
                r#"<mc:AlternateContent><mc:Choice Requires="{requires}"><v:shape style="width:1pt;height:1pt"><v:imagedata r:id="rIdPng"/></v:shape></mc:Choice><mc:Fallback><v:shape style="width:2pt;height:2pt"><v:imagedata r:id="rIdJpeg"/></v:shape></mc:Fallback></mc:AlternateContent>"#
            ))
        ));
        objects(&document)[0].preview().unwrap().width()
    };
    assert_eq!(shown("v"), Some(Pt(1.0)));
    assert_eq!(shown("w14"), Some(Pt(2.0)));
}

#[test]
fn reads_a_vml_picture_written_as_a_rectangle() {
    // A v:rect whose v:imagedata names an image shows it as a v:shape does, in a w:pict as
    // in a w:object (drawinglayer-pic-pos.docx and tdf127085.docx of LibreOffice's tests;
    // from the review of #437); a rectangle without one shows none.
    let body = format!(
        "<w:p>{}{}</w:p>",
        pict(
            r#"<v:rect style="position:absolute;margin-left:5pt;width:20pt;height:10pt;z-index:1"><v:imagedata r:id="rIdPng" o:title=""/></v:rect>"#
        ),
        pict(r#"<v:rect style="width:20pt;height:10pt" fillcolor="red"/>"#),
    );
    let document = with_images(&body);
    let drawings = vml_drawings(&document);
    let picture = drawings[0].picture().unwrap();
    assert_eq!(
        (picture.width(), picture.height()),
        (Some(Pt(20.0)), Some(Pt(10.0)))
    );
    assert_eq!(picture.anchor().unwrap().horizontal_offset(), Some(Pt(5.0)));
    assert_eq!(picture.image().map(Image::bytes), Some(PNG_BYTES));
    assert!(drawings[1].picture().is_none());
}

#[test]
fn reports_each_value_of_a_vml_picture_that_its_readers_do_not_take() {
    // #243: as a DrawingML picture's, a value the readers refuse is read as not written,
    // and reported as the document opens, once; a style's is reported by its declaration.
    let picture = vml_picture(
        "rIdPng",
        "position:absolute;width:-1pt;height:2em;rotation:90deg;flip:z;margin-left:1;left:auto;margin-top:6pt;top:x;z-index:1.5;mso-position-horizontal:middle;mso-position-horizontal-relative:paragraph;mso-position-vertical:absolute;mso-position-vertical-relative:text;mso-wrap-distance-left:-1pt;mso-wrap-distance-top:x",
        r#"o:allowincell="yes" o:allowoverlap="t" stroked="maybe""#,
        r#"cropleft="12%" croptop="0.1" gain="lots" blacklevel="0" grayscale="yes""#,
        r#"<v:stroke on="1"/><v:shadow on="x"/><w10:wrap type="around" anchorx="side" anchory="page"/>"#,
    );
    let document = with_images(&format!("<w:p>{picture}</w:p>"));
    assert_eq!(
        reported(&document),
        [
            r#"v:shape style="width:-1pt" is not valid; it is ignored"#,
            r#"v:shape style="height:2em" is not valid; it is ignored"#,
            r#"v:imagedata cropleft="12%" is not valid; it is ignored"#,
            r#"v:shape style="rotation:90deg" is not valid; it is ignored"#,
            r#"v:shape style="flip:z" is not valid; it is ignored"#,
            r#"v:stroke on="1" is not valid; it is ignored"#,
            r#"v:shape stroked="maybe" is not valid; it is ignored"#,
            r#"v:imagedata gain="lots" is not valid; it is ignored"#,
            r#"v:imagedata grayscale="yes" is not valid; it is ignored"#,
            r#"v:shadow on="x" is not valid; it is ignored"#,
            r#"v:shape style="mso-position-horizontal:middle" is not valid; it is ignored"#,
            r#"v:shape style="margin-left:1" is not valid; it is ignored"#,
            r#"v:shape style="left:auto" is not valid; it is ignored"#,
            r#"v:shape style="top:x" is not valid; it is ignored"#,
            r#"v:shape style="z-index:1.5" is not valid; it is ignored"#,
            r#"v:shape o:allowincell="yes" is not valid; it is ignored"#,
            r#"v:shape style="mso-wrap-distance-left:-1pt" is not valid; it is ignored"#,
            r#"v:shape style="mso-wrap-distance-top:x" is not valid; it is ignored"#,
            r#"w10:wrap type="around" is not valid; it is ignored"#,
            r#"w10:wrap anchorx="side" is not valid; it is ignored"#,
            r#"v:shape style="mso-position-horizontal-relative:paragraph" is not valid; it is ignored"#,
        ]
    );
    // Each is read as not written.
    let picture = vml_drawings(&document)[0].picture().unwrap();
    assert_eq!((picture.width(), picture.height()), (None, None));
    assert_eq!(picture.rotation(), 0.0);
    assert!(!picture.flip_horizontal() && !picture.flip_vertical());
    assert_eq!(picture.crop().unwrap().left(), 0.0);
    // With v:stroke's on and stroked not taken, the shape type's stroked="f" counts.
    assert!(!picture.has_outline());
    assert!(!picture.has_color_adjustments() && !picture.has_shadow());
    let anchor = picture.anchor().unwrap();
    assert_eq!(anchor.horizontal_align(), None);
    assert_eq!(anchor.horizontal_offset(), Some(Pt(0.0)));
    assert_eq!(anchor.vertical_offset(), Some(Pt(6.0)));
    assert_eq!(anchor.z_order(), 0);
    assert!(anchor.layout_in_cell());
    assert_eq!(anchor.distances().left(), Pt(9.0));
    assert_eq!(anchor.distances().top(), Pt(0.0));
    assert_eq!(anchor.wrap(), None);
    assert_eq!(anchor.horizontal_reference(), None);
    assert_eq!(
        anchor.vertical_reference(),
        Some(VerticalReference::Paragraph)
    );
}

#[test]
fn reports_the_values_after_one_that_decides_what_a_vml_picture_has() {
    // A value that already decides whether the picture has an outline, adjusted colours
    // or a shadow, or where it is, does not stop the values after it from being read
    // and reported: the offsets of an aligned picture, anchorx and anchory where the
    // style names a base on each axis; and a shape type's stroked is read too (from the
    // review of #435).
    let picture = vml_picture(
        "rIdPng",
        "position:absolute;width:1pt;height:1pt;mso-position-horizontal:center;margin-left:x;mso-position-horizontal-relative:margin;mso-position-vertical:center;margin-top:x;mso-position-vertical-relative:margin",
        r#"stroked="x""#,
        r#"gain="0.5" blacklevel="x" grayscale="t" bilevel="x""#,
        r#"<v:stroke on="t"/><v:shadow on="t"/><v:shadow on="x"/><w10:wrap anchorx="x" anchory="x"/>"#,
    );
    let typed = pict(
        r##"<v:shapetype id="t1" stroked="maybe"/><v:shape type="#t1" stroked="f" style="width:1pt;height:1pt"><v:imagedata r:id="rIdPng"/></v:shape>"##,
    );
    let document = with_images(&format!("<w:p>{picture}{typed}</w:p>"));
    assert_eq!(
        reported(&document),
        [
            r#"v:shape stroked="x" is not valid; it is ignored"#,
            r#"v:imagedata blacklevel="x" is not valid; it is ignored"#,
            r#"v:imagedata bilevel="x" is not valid; it is ignored"#,
            r#"v:shadow on="x" is not valid; it is ignored"#,
            r#"v:shape style="margin-left:x" is not valid; it is ignored"#,
            r#"v:shape style="margin-top:x" is not valid; it is ignored"#,
            r#"w10:wrap anchorx="x" is not valid; it is ignored"#,
            r#"w10:wrap anchory="x" is not valid; it is ignored"#,
            r#"v:shapetype stroked="maybe" is not valid; it is ignored"#,
        ]
    );
    let picture = vml_drawings(&document)[0].picture().unwrap();
    assert!(picture.has_outline() && picture.has_color_adjustments() && picture.has_shadow());
    let anchor = picture.anchor().unwrap();
    assert_eq!(
        anchor.horizontal_align(),
        Some(AnchorHorizontalAlign::Center)
    );
    assert_eq!(
        anchor.horizontal_reference(),
        Some(HorizontalReference::Margin)
    );
}

#[test]
fn reports_no_value_of_a_vml_picture_that_its_readers_take() {
    // Every value written as Word writes it; the values that place a floating picture
    // are not read for one in the line, and a declaration the readers do not know is
    // not theirs to report.
    let document = with_images(&format!(
        "<w:p>{}{}{}{}</w:p>",
        inline_vml_picture("rIdPng"),
        floating_vml_picture("rIdPng"),
        bare_floating_vml_picture("rIdPng"),
        vml_picture(
            "rIdPng",
            "width:1pt;height:1pt;margin-left:x;z-index:x;mso-fit-shape-to-text:t;flip:y x",
            r#"o:allowincell="x""#,
            r#"gain="65536f" blacklevel=".5" grayscale="t" bilevel="false""#,
            r#"<v:stroke on="true"/><v:shadow on=""/><w10:wrap type="x"/>"#,
        ),
    ));
    assert_eq!(reported(&document), Vec::<String>::new());
}

#[test]
fn reports_the_values_of_a_preview_and_of_a_rectangle() {
    // From the re-check of #437: an object's preview has its values checked as the
    // document opens, as a VML drawing's picture has, and a picture written as a v:rect
    // is named so where its style is reported.
    let document = with_images(&format!(
        "<w:p>{}{}{}</w:p>",
        object_preview("rIdPng", "width:-1pt;height:1pt"),
        pict(
            r#"<v:rect style="width:-2pt;height:1pt" stroked="maybe"><v:imagedata r:id="rIdPng"/></v:rect>"#
        ),
        object(r#"<v:rect style="width:1pt;height:x"><v:imagedata r:id="rIdPng"/></v:rect>"#),
    ));
    assert_eq!(
        reported(&document),
        [
            r#"v:shape style="width:-1pt" is not valid; it is ignored"#,
            r#"v:rect style="width:-2pt" is not valid; it is ignored"#,
            r#"v:rect stroked="maybe" is not valid; it is ignored"#,
            r#"v:rect style="height:x" is not valid; it is ignored"#,
        ]
    );
}

#[test]
fn reads_the_side_text_wraps_on_around_a_floating_vml_picture() {
    let read = |wrap: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            vml_picture(
                "rIdPng",
                "position:absolute;width:1pt;height:1pt",
                "",
                "",
                wrap
            )
        ));
        let anchor = vml_drawings(&document)[0]
            .picture()
            .unwrap()
            .anchor()
            .unwrap();
        ((anchor.wrap(), anchor.wrap_side()), reported(&document))
    };
    let sides = [
        ("both", WrapSide::BothSides),
        ("left", WrapSide::Left),
        ("right", WrapSide::Right),
        ("largest", WrapSide::Largest),
    ];
    for (kind, wraps) in [
        ("square", WrapKind::Square),
        ("tight", WrapKind::Tight),
        ("through", WrapKind::Through),
    ] {
        for (value, side) in sides {
            let wrap = format!(r#"<w10:wrap type="{kind}" side="{value}"/>"#);
            assert_eq!(
                read(&wrap),
                ((Some(wraps), Some(side)), Vec::new()),
                "{wrap}"
            );
        }
    }
    // Not written, the side is not known (ST_WrapSide's default is both); a value that is
    // not one of ST_WrapSide, such as DrawingML's `bothSides`, is reported and read as not
    // written. Without w10:wrap there is no side either.
    assert_eq!(
        read(r#"<w10:wrap type="square"/>"#),
        ((Some(WrapKind::Square), None), Vec::new())
    );
    assert_eq!(
        read(r#"<w10:wrap type="square" side="bothSides"/>"#),
        (
            (Some(WrapKind::Square), None),
            vec![r#"w10:wrap side="bothSides" is not valid; it is ignored"#.to_owned()]
        )
    );
    assert_eq!(read(""), ((None, None), Vec::new()));
    // As in DrawingML, wrapping top and bottom, or none, has no side, nor does a w10:wrap
    // without a type; a side that is not one of ST_WrapSide is reported all the same.
    assert_eq!(
        read(r#"<w10:wrap type="topAndBottom" side="left"/>"#),
        ((Some(WrapKind::TopAndBottom), None), Vec::new())
    );
    assert_eq!(
        read(r#"<w10:wrap type="none" side="right"/>"#),
        ((Some(WrapKind::None), None), Vec::new())
    );
    assert_eq!(
        read(r#"<w10:wrap side="largest"/>"#),
        ((None, None), Vec::new())
    );
    assert_eq!(
        read(r#"<w10:wrap type="topAndBottom" side="x"/>"#),
        (
            (Some(WrapKind::TopAndBottom), None),
            vec![r#"w10:wrap side="x" is not valid; it is ignored"#.to_owned()]
        )
    );
}

/// The wrapping polygon of the picture of a paragraph with a VML picture of this `style`
/// whose shape has these further attributes and whose `v:shape` has these children, as
/// its points, with what the document reports as it opens.
fn read_vml_wrap_polygon(
    style: &str,
    shape: &str,
    wrap: &str,
) -> (Option<Vec<(i64, i64)>>, Vec<String>) {
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        vml_picture("rIdPng", style, shape, "", wrap)
    ));
    let polygon = vml_drawings(&document)[0]
        .picture()
        .unwrap()
        .wrap_polygon()
        .map(|polygon| {
            assert!(!polygon.edited());
            polygon.points().to_vec()
        });
    (polygon, reported(&document))
}

const FLOATING: &str = "position:absolute;width:1pt;height:1pt";

#[test]
fn reads_the_wrapping_polygon_of_a_floating_vml_picture_wrapped_tight_or_through() {
    let triangle = vec![(0, 0), (0, 21_600), (21_600, 10_800), (0, 0)];
    for kind in ["tight", "through"] {
        let wrap = format!(r#"<w10:wrap type="{kind}"/>"#);
        // Pairs separated by spaces, by commas, by both, and with space around the list;
        // coordinates outside the frame, as Word writes them for a picture.
        for list in [
            "0 0 0 21600 21600 10800 0 0",
            "0,0,0,21600,21600,10800,0,0",
            "0, 0, 0, 21600, 21600, 10800, 0, 0",
            "0 0,0 21600,21600 10800,0 0",
            "  0 0   0 21600\t21600 10800 0 0  ",
        ] {
            assert_eq!(
                read_vml_wrap_polygon(FLOATING, &format!(r#"wrapcoords="{list}""#), &wrap),
                (Some(triangle.clone()), Vec::new()),
                "{kind}: {list}"
            );
        }
    }
    assert_eq!(
        read_vml_wrap_polygon(
            FLOATING,
            r#"wrapcoords="-21 0 -21 21600 21621 21600 21621 0 -21 0""#,
            r#"<w10:wrap type="tight"/>"#
        ),
        (
            Some(vec![
                (-21, 0),
                (-21, 21_600),
                (21_621, 21_600),
                (21_621, 0),
                (-21, 0)
            ]),
            Vec::new()
        )
    );
}

#[test]
fn reads_no_wrapping_polygon_of_a_vml_picture_not_wrapped_tight_or_through_or_not_floating() {
    let list = r#"wrapcoords="0 0 0 21600 21600 10800 0 0""#;
    for wrap in [
        r#"<w10:wrap type="square"/>"#,
        r#"<w10:wrap type="topAndBottom"/>"#,
        r#"<w10:wrap type="none"/>"#,
        r#"<w10:wrap/>"#,
        "",
    ] {
        assert_eq!(
            read_vml_wrap_polygon(FLOATING, list, wrap),
            (None, Vec::new()),
            "{wrap}"
        );
    }
    // In the line, a picture has none wherever one is written, and none is read, so that
    // none is reported.
    assert_eq!(
        read_vml_wrap_polygon(
            "width:1pt;height:1pt",
            r#"wrapcoords="0 0 oops""#,
            r#"<w10:wrap type="tight"/>"#
        ),
        (None, Vec::new())
    );
    // Tight without wrapcoords, with an empty list, with fewer than 3 points (not a
    // mistake, so not reported).
    for list in [
        String::new(),
        r#"wrapcoords="""#.to_owned(),
        r#"wrapcoords="  ""#.to_owned(),
        r#"wrapcoords="0 0""#.to_owned(),
        r#"wrapcoords="0 0 5 5""#.to_owned(),
    ] {
        assert_eq!(
            read_vml_wrap_polygon(FLOATING, &list, r#"<w10:wrap type="tight"/>"#),
            (None, Vec::new()),
            "{list}"
        );
    }
    assert_eq!(
        read_vml_wrap_polygon(
            FLOATING,
            r#"wrapcoords="0 0 5 5 0 5""#,
            r#"<w10:wrap type="tight"/>"#
        )
        .0,
        Some(vec![(0, 0), (5, 5), (0, 5)])
    );
}

#[test]
fn reports_a_wrapcoords_list_not_taken_and_reads_no_polygon() {
    let wrap = r#"<w10:wrap type="tight"/>"#;
    // A value that is not a whole number, one beyond ST_Coordinate's range, an odd number
    // of values, a separator that is not one: the list as a whole is reported, once, and
    // leaves no polygon.
    for list in [
        "0 0 0 21600 21600.5 10800",
        "0 0 0 21600 abc 10800",
        "0 0 0 21600 27273042316901 10800",
        "0 0 0 21600 21600 10800 7",
        "0;0;0;21600;21600;10800",
        "0 0 0 21600 1e3 10800",
    ] {
        assert_eq!(
            read_vml_wrap_polygon(FLOATING, &format!(r#"wrapcoords="{list}""#), wrap),
            (
                None,
                vec![format!(
                    r#"v:shape wrapcoords="{list}" is not valid; it is ignored"#
                )]
            ),
            "{list}"
        );
    }
    // Read whatever the wrapping, so that a list is reported on a picture that does not
    // use it.
    assert_eq!(
        read_vml_wrap_polygon(
            FLOATING,
            r#"wrapcoords="0 0 1""#,
            r#"<w10:wrap type="square"/>"#
        ),
        (
            None,
            vec![r#"v:shape wrapcoords="0 0 1" is not valid; it is ignored"#.to_owned()]
        )
    );
}

#[test]
fn reads_no_wrapcoords_of_more_than_4096_points_and_reports_it_once() {
    let wrap = r#"<w10:wrap type="tight"/>"#;
    let list = |n: usize| -> String {
        (0..n)
            .map(|k| format!("{k} {}", k % 7))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (polygon, reports) =
        read_vml_wrap_polygon(FLOATING, &format!(r#"wrapcoords="{}""#, list(4096)), wrap);
    assert_eq!(polygon.map(|points| points.len()), Some(4096));
    assert!(reports.is_empty());
    let (polygon, reports) =
        read_vml_wrap_polygon(FLOATING, &format!(r#"wrapcoords="{}""#, list(4097)), wrap);
    assert_eq!(polygon, None);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(
        reports[0].starts_with(r#"v:shape wrapcoords="0 0 1 1 2 2 "#)
            && reports[0].ends_with(r#" is not valid; it is ignored"#),
        "{}",
        reports[0]
    );
}
