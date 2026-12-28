//! Drawings: pictures in the line and floating, and their images.

use super::*;

const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const PICTURE_URI: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

/// The `a:graphic` of a picture of the image of relationship `id`, with these extra
/// children of `pic:blipFill` and of `pic:spPr`.
pub(super) fn graphic(id: &str, fill: &str, shape: &str) -> String {
    format!(
        r#"<a:graphic xmlns:a="{A}"><a:graphicData uri="{PICTURE_URI}"><pic:pic xmlns:pic="{PIC}"><pic:nvPicPr><pic:cNvPr id="0" name="p"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{id}"/>{fill}<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr>{shape}<a:prstGeom prst="rect"/></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
    )
}

/// A run with a picture in the line, 144 by 72 pt, of the image of relationship `id`.
pub(super) fn inline_picture(id: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:wp="{WP}" distT="0" distB="0" distL="0" distR="0"><wp:extent cx="1828800" cy="914400"/><wp:effectExtent l="0" t="25400" r="25400" b="0"/><wp:docPr id="1" name="Picture 1"/>{}</wp:inline></w:drawing></w:r>"#,
        graphic(
            id,
            r#"<a:srcRect l="10000" b="-5000"/>"#,
            r#"<a:xfrm rot="-5400000" flipH="1"><a:off x="0" y="0"/><a:ext cx="1828800" cy="914400"/></a:xfrm>"#
        )
    )
}

/// A run with a floating picture, 100 by 40 pt, of the image of relationship `id`: on
/// the right of the page, 10 pt above the top margin (the fallback of a position Word
/// 2010 writes in percent), behind the text, with square wrapping.
pub(super) fn floating_picture(id: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor xmlns:wp="{WP}" xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing" distT="0" distB="0" distL="114300" distR="-5" simplePos="0" relativeHeight="251659264" behindDoc="1" locked="0" layoutInCell="0" allowOverlap="false"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:align>right</wp:align></wp:positionH><mc:AlternateContent><mc:Choice Requires="wp14"><wp:positionV relativeFrom="margin"><wp14:pctPosVOffset>50000</wp14:pctPosVOffset></wp:positionV></mc:Choice><mc:Fallback><wp:positionV relativeFrom="topMargin"><wp:posOffset>-127000</wp:posOffset></wp:positionV></mc:Fallback></mc:AlternateContent><wp:extent cx="1270000" cy="508000"/><wp:effectExtent l="1in" t="0" r="0" b="0"/><wp:wrapSquare wrapText="bothSides"/><wp:docPr id="2" name="Logo"/>{}</wp:anchor></w:drawing></w:r>"#,
        graphic(id, "", "")
    )
}

/// A run with a floating picture of the image of relationship `id` that writes nothing
/// it may leave out: no attributes on `wp:anchor`, positions without `relativeFrom`, no
/// wrapping.
pub(super) fn bare_floating_picture(id: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor xmlns:wp="{WP}"><wp:simplePos x="0" y="0"/><wp:positionH><wp:posOffset>12700</wp:posOffset></wp:positionH><wp:positionV><wp:posOffset>25400</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:docPr id="4" name="Bare"/>{}</wp:anchor></w:drawing></w:r>"#,
        graphic(id, "", "")
    )
}

/// A run with a floating picture of the image of relationship `id`, as
/// [`bare_floating_picture`] writes it, around which text wraps as `wrap`, a `wp:wrap*`
/// element, says.
pub(super) fn wrapped_picture(id: &str, wrap: &str) -> String {
    bare_floating_picture(id).replace("<wp:docPr", &format!("{wrap}<wp:docPr"))
}

/// A run with a picture in the line whose width is negative.
pub(super) fn picture_of_negative_width(id: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:wp="{WP}"><wp:extent cx="-12700" cy="12700"/><wp:docPr id="5" name="Negative"/>{}</wp:inline></w:drawing></w:r>"#,
        graphic(id, "", "")
    )
}

/// A run with a group in the line: a picture among its parts is not the drawing's.
pub(super) fn group(id: &str) -> String {
    let wpg = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:wp="{WP}"><wp:extent cx="12700" cy="12700"/><wp:docPr id="3" name="Group"/><a:graphic xmlns:a="{A}"><a:graphicData uri="{wpg}"><wpg:wgp xmlns:wpg="{wpg}"><pic:pic xmlns:pic="{PIC}"><pic:blipFill><a:blip r:embed="{id}"/></pic:blipFill></pic:pic></wpg:wgp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

/// The relationships of the main part to the images of the tests: a PNG, a JPEG the
/// package calls `application/octet-stream`, an EMF, a GIF without a content type, an
/// image the package does not have, a linked image, and a header that shows the PNG
/// too.
pub(super) fn image_relationships() -> String {
    let image = |id: &str, target: &str| {
        format!(r#"<Relationship Id="{id}" Type="{IMAGE}" Target="{target}"/>"#)
    };
    [
        image("rIdPng", "media/image1.png"),
        image("rIdJpeg", "media/photo.bin"),
        image("rIdEmf", "media/image3.emf"),
        image("rIdGif", "media/animation"),
        image("rIdGone", "media/gone.png"),
        image("rIdGifAgain", "media/animation"),
        image("rIdWeb", "http://example.com/b.png"),
        r#"<Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="http://example.com/a.png" TargetMode="External"/>"#.to_owned(),
        r#"<Relationship Id="rIdHeader" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#.to_owned(),
    ]
    .concat()
}

/// A document with the images of [`image_relationships`] and `body`, whose last section
/// has the header, which shows the PNG through a relationship of its own.
pub(super) fn with_images(body: &str) -> Document {
    Document::from_bytes(images_package(body)).unwrap()
}

/// The package [`with_images`] opens.
pub(super) fn images_package(body: &str) -> Vec<u8> {
    let header = format!(
        r#"<w:hdr xmlns:w="{W}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:p>{}</w:p></w:hdr>"#,
        inline_picture("rId1")
    );
    let header_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{IMAGE}" Target="media/image1.png"/></Relationships>"#
    );
    let body = format!(
        r#"{body}<w:sectPr><w:headerReference w:type="default" r:id="rIdHeader"/></w:sectPr>"#
    );
    files_package(
        &body,
        &image_relationships(),
        &[
            ("word/media/image1.png", PNG_BYTES),
            ("word/media/photo.bin", JPEG_BYTES),
            ("word/media/image3.emf", b"\x01\0\0\0emf"),
            ("word/media/animation", b"GIF89a\x01\0\x01\0"),
            ("word/header1.xml", header.as_bytes()),
            ("word/_rels/header1.xml.rels", header_rels.as_bytes()),
        ],
        r#"<Default Extension="png" ContentType="image/png"/><Default Extension="bin" ContentType="application/octet-stream"/><Default Extension="emf" ContentType="image/x-emf"/>"#,
    )
}

/// The drawings of the body's runs, in order.
fn drawings(document: &Document) -> Vec<Drawing<'_>> {
    super::format::paragraphs(document)
        .into_iter()
        .flat_map(|paragraph| paragraph.runs())
        .flat_map(|run| run.content())
        .filter_map(|item| match item {
            RunContent::Drawing(drawing) => Some(drawing),
            _ => None,
        })
        .collect()
}

#[test]
fn reads_pictures_in_the_line_and_floating() {
    let body = format!(
        "<w:p>{}{}{}</w:p>",
        inline_picture("rIdPng"),
        floating_picture("rIdPng"),
        group("rIdJpeg")
    );
    let document = with_images(&body);
    let drawings = drawings(&document);
    assert_eq!(drawings.len(), 3);

    let inline = drawings[0];
    assert!(inline.is_inline());
    assert_eq!(
        (inline.width(), inline.height()),
        (Some(Pt(144.0)), Some(Pt(72.0)))
    );
    let extent = inline.effect_extent();
    assert_eq!(
        (extent.left(), extent.top(), extent.right(), extent.bottom()),
        (Pt(0.0), Pt(2.0), Pt(2.0), Pt(0.0))
    );
    assert_eq!(inline.anchor(), None);
    let picture = inline.picture().unwrap();
    let crop = picture.crop().unwrap();
    assert_eq!(
        (crop.left(), crop.top(), crop.right(), crop.bottom()),
        (0.1, 0.0, 0.0, -0.05)
    );
    assert_eq!(picture.rotation(), -90.0);
    assert!(picture.flip_horizontal());
    assert!(!picture.flip_vertical());
    let image = picture.image().unwrap();
    assert_eq!(
        (image.content_type(), image.bytes()),
        ("image/png", PNG_BYTES)
    );

    let floating = drawings[1];
    assert!(!floating.is_inline());
    assert_eq!(
        (floating.width(), floating.height()),
        (Some(Pt(100.0)), Some(Pt(40.0)))
    );
    // A universal measure, as Strict writes ST_Coordinate.
    assert_eq!(floating.effect_extent().left(), Pt(72.0));
    let anchor = floating.anchor().unwrap();
    assert_eq!(
        anchor.horizontal_reference(),
        Some(HorizontalReference::Page)
    );
    assert_eq!(
        anchor.horizontal_align(),
        Some(AnchorHorizontalAlign::Right)
    );
    assert_eq!(anchor.horizontal_offset(), None);
    // The fallback, as the reader does not implement wp14.
    assert_eq!(
        anchor.vertical_reference(),
        Some(VerticalReference::TopMargin)
    );
    assert_eq!(anchor.vertical_align(), None);
    assert_eq!(anchor.vertical_offset(), Some(Pt(-10.0)));
    assert_eq!(anchor.wrap(), Some(WrapKind::Square));
    assert!(anchor.behind_text());
    assert!(!anchor.layout_in_cell());
    assert!(!anchor.allow_overlap());
    assert_eq!(anchor.z_order(), 251_659_264);
    let distances = anchor.distances();
    // distR is unsigned: -5 is not a distance.
    assert_eq!(
        (
            distances.left(),
            distances.top(),
            distances.right(),
            distances.bottom()
        ),
        (Pt(9.0), Pt(0.0), Pt(0.0), Pt(0.0))
    );
    assert!(floating.picture().unwrap().crop().is_none());

    // A group shows no picture of its own, and the image of the picture among its parts
    // is not read.
    assert!(drawings[2].picture().is_none());
    assert!(drawings[2].is_inline());

    // The PNG is read once for both pictures and the header's.
    assert_eq!(document.images.len(), 1);
    let header = document
        .sections()
        .next()
        .unwrap()
        .header(HeaderFooterKind::Default)
        .unwrap();
    let Block::Paragraph(paragraph) = header.blocks().next().unwrap() else {
        panic!("a paragraph");
    };
    let shown = paragraph
        .runs()
        .flat_map(|run| run.content())
        .find_map(|item| match item {
            RunContent::Drawing(drawing) => drawing.picture()?.image(),
            _ => None,
        })
        .unwrap();
    assert!(std::ptr::eq(shown.bytes(), image.bytes()));
    // The floating picture's negative distance, which is read as none, is reported; no
    // other value is.
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        messages,
        [
            "/word/document.xml, line 1, column 1376: wp:anchor distR=\"-5\" is not valid; it is ignored"
        ]
    );
}

#[test]
fn reads_pictures_whose_image_is_missing_or_linked() {
    let body = format!(
        "<w:p>{}{}{}{}</w:p>",
        inline_picture("rIdNone"),
        inline_picture("rIdGone"),
        inline_picture("rIdLink"),
        inline_picture("rIdJpeg")
    );
    let document = with_images(&body);
    let drawings = drawings(&document);
    let images: Vec<Option<&str>> = drawings
        .iter()
        .map(|drawing| Some(drawing.picture()?.image()?.content_type()))
        .collect();
    // The image the package calls octet-stream is still read; the layout knows it by
    // its signature.
    assert_eq!(images, [None, None, None, Some("application/octet-stream")]);
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages[0]
            .ends_with("a picture names the relationship rIdNone, which the part does not have")
    );
    assert!(messages[1].ends_with(
        "a picture shows the image /word/media/gone.png, which the package does not have"
    ));
}

#[test]
fn reads_what_a_floating_picture_leaves_out_and_a_negative_size() {
    let body = format!(
        "<w:p>{}{}</w:p>",
        bare_floating_picture("rIdPng"),
        picture_of_negative_width("rIdPng")
    );
    let document = with_images(&body);
    let drawings = drawings(&document);
    let anchor = drawings[0].anchor().unwrap();
    assert_eq!(
        (anchor.horizontal_reference(), anchor.horizontal_offset()),
        (None, Some(Pt(1.0)))
    );
    assert_eq!(
        (anchor.vertical_reference(), anchor.vertical_offset()),
        (None, Some(Pt(2.0)))
    );
    assert_eq!((anchor.wrap(), anchor.wrap_side()), (None, None));
    // ECMA-376 Part 1, §20.4.2.3 requires layoutInCell and allowOverlap; missing, they
    // are taken as on, our choice, and the others as off.
    assert!(anchor.layout_in_cell() && anchor.allow_overlap());
    assert!(!anchor.behind_text());
    assert_eq!(anchor.z_order(), 0);
    assert_eq!(anchor.distances(), Offsets::default());
    // ST_PositiveCoordinate: a negative width is no width.
    assert_eq!(
        (drawings[1].width(), drawings[1].height()),
        (None, Some(Pt(1.0)))
    );
}

#[test]
fn reports_an_image_that_cannot_be_read_once_and_reads_the_rest() {
    // Two pictures of one damaged image: the package's check of the entry fails, which
    // is reported once; the document still opens.
    let body = format!(
        "<w:p>{}{}{}{}</w:p>",
        inline_picture("rIdGif"),
        inline_picture("rIdGif"),
        inline_picture("rIdGifAgain"),
        inline_picture("rIdPng")
    );
    let mut package = images_package(&body);
    let at = package
        .windows(6)
        .position(|window| window == b"GIF89a")
        .unwrap();
    package[at + 6] ^= 0xFF;
    let document = Document::from_bytes(package).unwrap();
    let images: Vec<bool> = drawings(&document)
        .iter()
        .map(|drawing| drawing.picture().unwrap().image().is_some())
        .collect();
    // Through a second relationship too, the damaged part is not read again.
    assert_eq!(images, [false, false, false, true]);
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("a picture's image cannot be read: ")
            && messages[0].contains("word/media/animation"),
        "{messages:?}"
    );
}

/// A package with one image part, `/word/media/image1.png` of `bytes`, and a picture for
/// each of `spellings` of its name, each through a relationship of its own.
fn image_spelled(spellings: &[&str], bytes: &[u8]) -> Vec<u8> {
    let pictures: String = (0..spellings.len())
        .map(|n| inline_picture(&format!("rId{n}")))
        .collect();
    let relationships: String = spellings
        .iter()
        .enumerate()
        .map(|(n, target)| {
            format!(r#"<Relationship Id="rId{n}" Type="{IMAGE}" Target="{target}"/>"#)
        })
        .collect();
    files_package(
        &format!("<w:p>{pictures}</w:p>"),
        &relationships,
        &[("word/media/image1.png", bytes)],
        r#"<Default Extension="png" ContentType="image/png"/>"#,
    )
}

/// Six spellings of `/word/media/image1.png`: in upper and lower case, percent-encoded and
/// as an absolute name.
const SPELLINGS: [&str; 6] = [
    "media/image1.png",
    "media/Image1.png",
    "Media/IMAGE1.PNG",
    "media/im%61ge1.png",
    "media/im%41ge1.pn%67",
    "/WORD/media/image1.png",
];

#[test]
fn reads_an_image_part_once_however_relationships_spell_its_name() {
    let package = image_spelled(&SPELLINGS, PNG_BYTES);
    // Room for every part to be read once and no more: a second reading of the image goes
    // past it.
    let total = size_of_entries(&package);
    let document = open_within(&package, total).unwrap();
    assert!(messages(&document).is_empty(), "{:?}", messages(&document));
    let shown: Vec<&[u8]> = drawings(&document)
        .iter()
        .map(|drawing| drawing.picture().unwrap().image().unwrap().bytes())
        .collect();
    assert_eq!(shown, [PNG_BYTES; 6]);
    assert!(shown.iter().all(|bytes| std::ptr::eq(*bytes, shown[0])));
    assert_eq!(document.images.len(), 1);
    // The limit still stops the reading.
    let err = open_within(&package, total - 1).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded { .. }), "{err}");
}

#[test]
fn reports_an_image_part_it_cannot_read_once_however_relationships_spell_its_name() {
    let mut package = image_spelled(&SPELLINGS, PNG_BYTES);
    let at = package
        .windows(PNG_BYTES.len())
        .position(|window| window == PNG_BYTES)
        .unwrap();
    package[at + 1] ^= 0xFF;
    let document = Document::from_bytes(package).unwrap();
    assert!(
        drawings(&document)
            .iter()
            .all(|drawing| drawing.picture().unwrap().image().is_none())
    );
    let messages = messages(&document);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("a picture's image cannot be read: "),
        "{messages:?}"
    );
}

#[test]
fn stops_at_a_limit_of_the_package_while_reading_images() {
    // The only picture is the header's, so its image is the last part read: below the
    // least total size of the parts read that opens the document, the limit stops the
    // reading rather than being reported as an image that cannot be read.
    let package = images_package("<w:p/>");
    let opened = |total| {
        LoadOptions::new()
            .with_limits(Limits::new().with_max_total_size(total))
            .open_bytes(package.clone())
    };
    let (mut low, mut high) = (0, 1 << 20);
    while low + 1 < high {
        let middle = (low + high) / 2;
        if opened(middle).is_ok() {
            high = middle;
        } else {
            low = middle;
        }
    }
    let err = opened(high - 1).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded { .. }), "{err}");
    let document = opened(high).unwrap();
    let header = document
        .sections()
        .next()
        .unwrap()
        .header(HeaderFooterKind::Default)
        .unwrap();
    let Block::Paragraph(paragraph) = header.blocks().next().unwrap() else {
        panic!("a paragraph");
    };
    let image = paragraph
        .runs()
        .flat_map(|run| run.content())
        .find_map(|item| match item {
            RunContent::Drawing(drawing) => drawing.picture()?.image(),
            _ => None,
        });
    assert_eq!(image.map(Image::bytes), Some(PNG_BYTES));
}

/// A run with a floating picture of the image of relationship `id`, whose `wp:anchor` has
/// these attributes and these children before its `wp:docPr`.
pub(super) fn anchored(id: &str, attributes: &str, children: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor xmlns:wp="{WP}" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1" {attributes}>{children}<wp:docPr id="1" name="p"/>{}</wp:anchor></w:drawing></w:r>"#,
        graphic(id, "", "")
    )
}

/// A length of 308 digits and a unit, which is infinite as a number of points.
pub(super) fn endless() -> String {
    format!("{}in", "1".repeat(308))
}

#[test]
fn reads_lengths_in_every_unit_and_within_a_coordinate_s_range() {
    let endless = endless();
    let children = format!(
        r#"<wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{endless}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>6pi</wp:posOffset></wp:positionV><wp:extent cx="{endless}" cy="72pt"/><wp:effectExtent l="{endless}" t="2.54cm" r="25.4mm" b="6pc"/><wp:wrapNone/>"#
    );
    let attributes = format!(r#"simplePos="0" distT="{endless}" distB="1in" distL="0" distR="0""#);
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        anchored("rIdPng", &attributes, &children)
    ));
    let drawing = drawings(&document)[0];
    let near = |length: Pt, points: f64| (length.0 - points).abs() < 1e-9;
    // Beyond ST_Coordinate's range a length is none, as one not written.
    assert_eq!(drawing.width(), None);
    assert!(near(drawing.height().unwrap(), 72.0));
    let effect = drawing.effect_extent();
    assert_eq!(effect.left(), Pt(0.0));
    for side in [effect.top(), effect.right(), effect.bottom()] {
        assert!(near(side, 72.0), "{side:?}");
    }
    let anchor = drawing.anchor().unwrap();
    assert_eq!(anchor.horizontal_offset(), None);
    assert!(near(anchor.vertical_offset().unwrap(), 72.0));
    assert_eq!(anchor.distances().top(), Pt(0.0));
    assert!(near(anchor.distances().bottom(), 72.0));
}

#[test]
fn places_a_picture_by_its_simple_position_when_the_anchor_says_so() {
    let children = |x: &str| {
        format!(
            r#"<wp:simplePos x="{x}" y="1in"/><wp:positionH relativeFrom="column"><wp:align>center</wp:align></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>12700</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:wrapNone/>"#
        )
    };
    let document = with_images(&format!(
        "<w:p>{}{}{}</w:p>",
        anchored("rIdPng", r#"simplePos="1""#, &children("10cm")),
        anchored("rIdPng", r#"simplePos="0""#, &children("10cm")),
        anchored("rIdPng", r#"simplePos="1""#, &children("wide")),
    ));
    let anchors: Vec<Anchor> = drawings(&document)
        .iter()
        .map(|drawing| drawing.anchor().unwrap())
        .collect();
    // On: wp:simplePos, from the page's top left corner (ECMA-376 Part 1, §20.4.2.3).
    let on = anchors[0];
    assert_eq!(on.horizontal_reference(), Some(HorizontalReference::Page));
    assert_eq!(on.horizontal_align(), None);
    assert!((on.horizontal_offset().unwrap().0 - 100.0 * 72.0 / 25.4).abs() < 1e-9);
    assert_eq!(on.vertical_reference(), Some(VerticalReference::Page));
    assert_eq!(on.vertical_offset(), Some(Pt(72.0)));
    // Off, or a simple position that is not one: wp:positionH and wp:positionV.
    for anchor in [anchors[1], anchors[2]] {
        assert_eq!(
            anchor.horizontal_reference(),
            Some(HorizontalReference::Column)
        );
        assert_eq!(
            anchor.horizontal_align(),
            Some(AnchorHorizontalAlign::Center)
        );
        assert_eq!(
            anchor.vertical_reference(),
            Some(VerticalReference::Paragraph)
        );
        assert_eq!(anchor.vertical_offset(), Some(Pt(1.0)));
    }
}

#[test]
fn refuses_a_picture_s_attribute_values_with_whitespace_around_them_as_word_does() {
    // Office accepts only atomic values already normalized (MS-OI29500 2.1.1(a), #243):
    // " 914400 " is no width, " 1 " does not put the picture behind the text, and " 7" is
    // no stacking order. A picture written so takes the defaults.
    let picture = |behind: &str, height: &str, cx: &str| {
        format!(
            r#"<w:p><w:r><w:drawing><wp:anchor xmlns:wp="{WP}" relativeHeight="{height}" behindDoc="{behind}" locked="0" layoutInCell="1" allowOverlap="1" simplePos="0"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="12700"/><wp:wrapNone/><wp:docPr id="1" name="p"/>{}</wp:anchor></w:drawing></w:r></w:p>"#,
            graphic("rIdPng", "", "")
        )
    };
    let document = with_images(&picture(" 1 ", " 7", " 914400 "));
    let drawing = drawings(&document)[0];
    let anchor = drawing.anchor().unwrap();
    assert!(!anchor.behind_text());
    assert_eq!(anchor.z_order(), 0);
    assert_eq!((drawing.width(), drawing.height()), (None, Some(Pt(1.0))));
    // Written as Word writes them, they are read.
    let document = with_images(&picture("1", "7", "914400"));
    let drawing = drawings(&document)[0];
    let anchor = drawing.anchor().unwrap();
    assert!(anchor.behind_text());
    assert_eq!(anchor.z_order(), 7);
    assert_eq!(drawing.width(), Some(Pt(72.0)));
}

#[test]
fn refuses_a_picture_s_shares_and_angles_with_whitespace_around_them_as_word_does() {
    // From the review of #383: the crop's shares, the rotation and the camera's angles
    // are atomic values too (MS-OI29500 2.1.1(a), #243).
    let picture = |crop: &str, rotation: &str, angle: &str| {
        let fill = format!(r#"<a:srcRect l="{crop}" t="20000"/>"#);
        let shape = format!(
            r#"<a:xfrm rot="{rotation}"><a:off x="0" y="0"/><a:ext cx="12700" cy="12700"/></a:xfrm><a:scene3d><a:camera prst="orthographicFront"><a:rot lat="0" lon="0" rev="{angle}"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#
        );
        format!(
            r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="{WP}"><wp:extent cx="12700" cy="12700"/><wp:docPr id="1" name="p"/>{}</wp:inline></w:drawing></w:r></w:p>"#,
            graphic("rIdPng", &fill, &shape)
        )
    };
    let read = |crop: &str, rotation: &str, angle: &str| {
        let document = with_images(&picture(crop, rotation, angle));
        let drawing = drawings(&document)[0];
        let picture = drawing.picture().unwrap();
        (
            picture.crop().unwrap().left(),
            picture.rotation(),
            picture.has_effects(),
        )
    };
    // As Word writes them: a tenth cropped, turned a quarter, a camera turned about its
    // axis.
    assert_eq!(read("10000", "5400000", "60000"), (0.1, 90.0, true));
    // With whitespace around them, none is a value: nothing cropped or turned.
    assert_eq!(read(" 10000", "5400000 ", " 60000"), (0.0, 0.0, false));
}

#[test]
fn reads_a_crop_that_cuts_nothing_off_as_none() {
    // #787: Word writes an empty a:srcRect into a picture that is not cropped, as in
    // business/form-gsa-reseller-form.docx.
    let crop = |fill: &str| {
        let picture = inline_picture("rIdPng").replace(r#"<a:srcRect l="10000" b="-5000"/>"#, fill);
        let document = with_images(&format!("<w:p>{picture}</w:p>"));
        drawings(&document)[0].picture().unwrap().crop()
    };
    for nothing in [
        "",
        "<a:srcRect/>",
        r#"<a:srcRect l="0" t="0" r="0" b="0"/>"#,
        r#"<a:srcRect r="0%"/>"#,
    ] {
        assert_eq!(crop(nothing), None, "{nothing}");
    }
    for side in ["l", "t", "r", "b"] {
        let one = format!(r#"<a:srcRect {side}="1"/>"#);
        assert!(crop(&one).is_some(), "{one}");
    }
}

#[test]
fn refuses_a_position_offset_or_alignment_with_whitespace_around_it_as_word_does() {
    // #243: Word does not open a document with a line feed beside the value of a
    // wp:posOffset, or beside those of both its wp:align ([MS-OI29500] 2.1.1 a). Such a
    // value is reported and read as not written.
    let children = "<wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>\n12700 </wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:align> top</wp:align></wp:positionV><wp:extent cx=\"12700\" cy=\"12700\"/><wp:wrapNone/>";
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        anchored("rIdPng", r#"simplePos="0""#, children)
    ));
    let anchor = drawings(&document)[0].anchor().unwrap();
    assert_eq!(anchor.horizontal_offset(), None);
    assert_eq!(anchor.vertical_align(), None);
    assert_eq!(
        reported(&document),
        [
            "the text \"\n12700 \" of wp:posOffset is not valid; it is ignored",
            r#"the text " top" of wp:align is not valid; it is ignored"#,
        ]
    );
    // Without the whitespace, both are read.
    let children = children.replace("\n12700 ", "12700").replace(" top", "top");
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        anchored("rIdPng", r#"simplePos="0""#, &children)
    ));
    let anchor = drawings(&document)[0].anchor().unwrap();
    assert_eq!(anchor.horizontal_offset(), Some(Pt(1.0)));
    assert!(anchor.vertical_align().is_some());
    assert!(reported(&document).is_empty());
}

/// The diagnostics of a document, without the place each names.
pub(super) fn reported(document: &Document) -> Vec<String> {
    document
        .diagnostics()
        .iter()
        .map(|diagnostic| {
            let message = diagnostic.message();
            assert!(
                message.starts_with("/word/document.xml, line "),
                "{message}"
            );
            message
                .split_once(": ")
                .map_or(message, |(_, what)| what)
                .to_owned()
        })
        .collect()
}

#[test]
fn reports_each_value_of_a_picture_that_its_readers_do_not_take() {
    // #243: a value the readers refuse is read as not written, and reported as the
    // document opens, once, even where the picture does not use it (wp:simplePos with
    // simplePos off, the offset of an aligned position).
    let children = "<wp:simplePos x=\"wide\" y=\"0\"/><wp:positionH relativeFrom=\"leftEdge\"><wp:align>middle</wp:align><wp:posOffset>12700</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>\n12 700</wp:posOffset></wp:positionV><wp:extent cx=\"-12700\" cy=\" 12700\"/><wp:effectExtent l=\"x\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/>";
    let graphic = format!(
        r#"<a:graphic xmlns:a="{A}"><a:graphicData uri="{PICTURE_URI}"><pic:pic xmlns:pic="{PIC}"><pic:nvPicPr><pic:cNvPr id="0" name="p"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdPng"><a:lum bright="half"/><a:alphaModFix amt="all"/><a:hsl hue="x" sat="0" lum="0"/></a:blip><a:srcRect l="10.5" t="0"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm rot="90.5" flipH="yes" flipV="TRUE"><a:off x="0" y="0"/><a:ext cx="12700" cy="12700"/></a:xfrm><a:prstGeom prst="rect"/><a:scene3d><a:camera prst="orthographicFront"><a:rot lat="0.5" lon="0" rev="0"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d><a:sp3d extrusionH="deep" contourW="0"/></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
    );
    let anchor = format!(
        r#"<w:p><w:r><w:drawing><wp:anchor xmlns:wp="{WP}" distT="-1" distB=" 0" distL="1em" distR="0" simplePos="maybe" relativeHeight="-1" behindDoc=" 1 " locked="0" layoutInCell="yes" allowOverlap="2">{children}<wp:docPr id="1" name="p"/>{graphic}</wp:anchor></w:drawing></w:r></w:p>"#
    );
    let document = with_images(&anchor);
    assert_eq!(
        reported(&document),
        [
            r#"wp:extent cx="-12700" is not valid; it is ignored"#,
            r#"wp:extent cy=" 12700" is not valid; it is ignored"#,
            r#"wp:effectExtent l="x" is not valid; it is ignored"#,
            r#"wp:anchor behindDoc=" 1 " is not valid; it is ignored"#,
            r#"wp:anchor layoutInCell="yes" is not valid; it is ignored"#,
            r#"wp:anchor allowOverlap="2" is not valid; it is ignored"#,
            r#"wp:anchor relativeHeight="-1" is not valid; it is ignored"#,
            r#"wp:anchor distL="1em" is not valid; it is ignored"#,
            r#"wp:anchor distT="-1" is not valid; it is ignored"#,
            r#"wp:anchor distB=" 0" is not valid; it is ignored"#,
            r#"wp:anchor simplePos="maybe" is not valid; it is ignored"#,
            r#"wp:positionH relativeFrom="leftEdge" is not valid; it is ignored"#,
            r#"the text "middle" of wp:align is not valid; it is ignored"#,
            "the text \"\n12 700\" of wp:posOffset is not valid; it is ignored",
            r#"wp:simplePos x="wide" is not valid; it is ignored"#,
            r#"a:srcRect l="10.5" is not valid; it is ignored"#,
            r#"a:lum bright="half" is not valid; it is ignored"#,
            r#"a:alphaModFix amt="all" is not valid; it is ignored"#,
            r#"a:hsl hue="x" is not valid; it is ignored"#,
            r#"a:rot lat="0.5" is not valid; it is ignored"#,
            r#"a:sp3d extrusionH="deep" is not valid; it is ignored"#,
            r#"a:xfrm rot="90.5" is not valid; it is ignored"#,
            r#"a:xfrm flipH="yes" is not valid; it is ignored"#,
            r#"a:xfrm flipV="TRUE" is not valid; it is ignored"#,
        ]
    );
    // Each is read as not written.
    let drawing = drawings(&document)[0];
    assert_eq!((drawing.width(), drawing.height()), (None, None));
    assert_eq!(drawing.effect_extent(), Offsets::default());
    let anchor = drawing.anchor().unwrap();
    assert!(!anchor.behind_text() && anchor.layout_in_cell() && anchor.allow_overlap());
    assert_eq!(anchor.z_order(), 0);
    assert_eq!(anchor.distances(), Offsets::default());
    assert_eq!(anchor.horizontal_reference(), None);
    assert_eq!(anchor.horizontal_align(), None);
    assert_eq!(anchor.horizontal_offset(), Some(Pt(1.0)));
    assert_eq!(anchor.vertical_offset(), None);
    let picture = drawing.picture().unwrap();
    assert_eq!(picture.crop(), None);
    assert_eq!(picture.rotation(), 0.0);
    assert!(!picture.flip_horizontal() && !picture.flip_vertical());
    assert!(!picture.has_color_effects() && !picture.has_effects());
}

#[test]
fn reports_the_values_after_one_that_decides_what_a_picture_has() {
    // A value that already decides whether the picture has effects, or where an aligned
    // position puts it, does not stop the values after it from being read and reported:
    // a contrast after a brightness, a saturation after a hue, a camera's longitude after
    // a latitude that turns it, a depth beside a bevel (from the review of #435).
    let graphic = format!(
        r#"<a:graphic xmlns:a="{A}"><a:graphicData uri="{PICTURE_URI}"><pic:pic xmlns:pic="{PIC}"><pic:nvPicPr><pic:cNvPr id="0" name="p"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdPng"><a:grayscl/><a:lum bright="1" contrast="x"/><a:hsl hue="1" sat="x" lum="0"/></a:blip><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:prstGeom prst="rect"/><a:effectLst><a:glow rad="1"/></a:effectLst><a:scene3d><a:camera prst="orthographicFront"><a:rot lat="60000" lon="x" rev="0"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d><a:sp3d extrusionH="x"><a:bevelT/></a:sp3d></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
    );
    let anchor = format!(
        r#"<w:p><w:r><w:drawing><wp:anchor xmlns:wp="{WP}" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:align>center</wp:align><wp:posOffset>x</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:wrapNone/><wp:docPr id="1" name="p"/>{graphic}</wp:anchor></w:drawing></w:r></w:p>"#
    );
    let document = with_images(&anchor);
    assert_eq!(
        reported(&document),
        [
            r#"the text "x" of wp:posOffset is not valid; it is ignored"#,
            r#"a:lum contrast="x" is not valid; it is ignored"#,
            r#"a:hsl sat="x" is not valid; it is ignored"#,
            r#"a:rot lon="x" is not valid; it is ignored"#,
            r#"a:sp3d extrusionH="x" is not valid; it is ignored"#,
        ]
    );
    let picture = drawings(&document)[0].picture().unwrap();
    assert!(picture.has_color_effects() && picture.has_effects());
}

#[test]
fn shortens_a_long_refused_value_in_its_message() {
    // From the re-check of #435: a message shows a refused value only as far as its first
    // 64 characters, as every diagnostic does, and so far is it kept.
    let long = "x".repeat(100);
    let vml = super::vml::vml_picture("rIdPng", &format!("width:{long};height:1pt"), "", "", "");
    let document = with_images(&format!(
        "<w:p>{}{vml}</w:p>",
        inline_picture("rIdPng").replacen(r#"cx="1828800""#, &format!(r#"cx="{long}""#), 1),
    ));
    let kept = "x".repeat(64);
    let declaration = format!("width:{}", "x".repeat(58));
    assert_eq!(
        reported(&document),
        [
            format!(r#"wp:extent cx="{kept}…" is not valid; it is ignored"#),
            format!(r#"v:shape style="{declaration}…" is not valid; it is ignored"#),
        ]
    );
}

#[test]
fn reports_no_value_of_a_picture_that_its_readers_take() {
    // Every value written as Word writes it, in either form where there are two; the
    // distances of a frame in the line are not read, so not reported either (from the
    // review of #435).
    let document = with_images(&format!(
        "<w:p>{}{}{}{}</w:p>",
        inline_picture("rIdPng"),
        inline_picture("rIdPng").replacen(r#"distT="0""#, r#"distT="-1""#, 1),
        anchored(
            "rIdPng",
            r#"simplePos="true" distT="0" distB="1in" distL="0" distR="0""#,
            r#"<wp:simplePos x="12700" y="-1pt"/><wp:positionH relativeFrom="column"><wp:align>center</wp:align></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>-12700</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="0"/><wp:effectExtent l="-12700" t="0" r="0" b="0"/><wp:wrapNone/>"#,
        ),
        bare_floating_picture("rIdPng"),
    ));
    assert_eq!(reported(&document), Vec::<String>::new());
}

#[test]
fn reads_a_strict_picture() {
    let xml = r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships" conformance="strict"><w:body><w:p><w:r><w:drawing><wp:inline xmlns:wp="http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"><wp:extent cx="2in" cy="1in"/><wp:docPr id="1" name="p"/><a:graphic xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"><a:graphicData uri="http://purl.oclc.org/ooxml/drawingml/picture"><pic:pic xmlns:pic="http://purl.oclc.org/ooxml/drawingml/picture"><pic:blipFill><a:blip r:embed="rIdNone"/><a:srcRect l="10%" r="-5.5%"/></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body></w:document>"#;
    let document = Document::from_bytes(package(DOCUMENT, xml, &[])).unwrap();
    let drawing = drawings(&document)[0];
    assert!(drawing.is_inline());
    assert_eq!(
        (drawing.width(), drawing.height()),
        (Some(Pt(144.0)), Some(Pt(72.0)))
    );
    let crop = drawing.picture().unwrap().crop().unwrap();
    assert!((crop.left() - 0.1).abs() < 1e-12);
    assert!((crop.right() + 0.055).abs() < 1e-12);
}

#[test]
fn reports_an_image_target_that_is_no_part() {
    // An internal relationship whose target is no part name is reported; an external
    // one is never loaded and not reported.
    let document = with_images(&format!(
        "<w:p>{}{}</w:p>",
        inline_picture("rIdWeb"),
        inline_picture("rIdLink")
    ));
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0]
            .ends_with("a picture's image http://example.com/b.png is not a part of the package"),
        "{messages:?}"
    );
}

#[test]
fn shows_a_drawing_as_written_and_a_picture_briefly() {
    let document = with_images(&format!("<w:p>{}</w:p>", group("rIdPng")));
    let drawing = drawings(&document)[0];
    let xml = drawing.to_xml();
    assert!(xml.starts_with("<w:drawing"), "{xml}");
    assert!(xml.contains("wpg:wgp"), "{xml}");
    let document = with_images(&format!("<w:p>{}</w:p>", inline_picture("rIdPng")));
    let picture = drawings(&document)[0].picture().unwrap();
    let debug = format!("{picture:?}");
    assert!(
        debug.starts_with("Picture {") && debug.len() < 300,
        "{debug}"
    );
}

#[test]
fn reads_lengths_and_shares_only_of_the_schema_s_pattern_and_range() {
    // ST_Coordinate's range in EMUs is -27273042329600 to 27273042316900: the edges are
    // read, one past them is not, nor 400,000,000 inches.
    let width = |cx: &str| {
        let document = with_images(&format!(
            "<w:p>{}</w:p>",
            anchored(
                "rIdPng",
                r#"simplePos="0""#,
                &format!(
                    r#"<wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{cx}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:wrapNone/>"#
                )
            )
        ));
        drawings(&document)[0].anchor().unwrap().horizontal_offset()
    };
    assert_eq!(
        width("27273042316900"),
        Some(Pt(27_273_042_316_900.0 / 12_700.0))
    );
    assert_eq!(
        width("-27273042329600"),
        Some(Pt(-27_273_042_329_600.0 / 12_700.0))
    );
    for value in [
        "27273042316901",
        "-27273042329601",
        "400000000in",
        // Not of the pattern -?[0-9]+(\.[0-9]+)? before the unit.
        "1e2in",
        "+1in",
        ".5in",
        "1.in",
        "infin",
    ] {
        assert_eq!(width(value), None, "{value}");
    }
    // A crop in percent of the same pattern; others are not read.
    let crop = |l: &str| {
        let fill = format!(r#"<a:srcRect l="{l}"/>"#);
        let picture = format!(
            r#"<w:r><w:drawing><wp:inline xmlns:wp="{WP}"><wp:extent cx="12700" cy="12700"/><wp:docPr id="1" name="p"/>{}</wp:inline></w:drawing></w:r>"#,
            graphic("rIdPng", &fill, "")
        );
        let document = with_images(&format!("<w:p>{picture}</w:p>"));
        drawings(&document)[0]
            .picture()
            .unwrap()
            .crop()
            .map(|crop| crop.left())
    };
    assert!(crop("12.5%").is_some_and(|left| (left - 0.125).abs() < 1e-12));
    for value in ["1e3%", "inf%", "+5%", ".5%"] {
        assert_eq!(crop(value), None, "{value}");
    }
    // A simple position without y is not one: the other position counts.
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        anchored(
            "rIdPng",
            r#"simplePos="1""#,
            r#"<wp:simplePos x="12700"/><wp:positionH relativeFrom="column"><wp:posOffset>25400</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>38100</wp:posOffset></wp:positionV><wp:extent cx="12700" cy="12700"/><wp:wrapNone/>"#
        )
    ));
    let anchor = drawings(&document)[0].anchor().unwrap();
    assert_eq!(
        (anchor.horizontal_reference(), anchor.horizontal_offset()),
        (Some(HorizontalReference::Column), Some(Pt(2.0)))
    );
    assert_eq!(
        (anchor.vertical_reference(), anchor.vertical_offset()),
        (Some(VerticalReference::Paragraph), Some(Pt(3.0)))
    );
}

#[test]
fn reads_drawings_through_markup_compatibility() {
    // Issue #312: what lies below w:drawing goes through Markup Compatibility as the
    // rest of the body does, since the namespaces the picture reader reads are
    // understood.
    let picture = inline_picture("rIdPng");
    for (from, to) in [
        ("<a:blip ", r#"<a:blip mc:MustUnderstand="w14" "#),
        ("<wp:inline ", r#"<wp:inline mc:MustUnderstand="w14" "#),
        ("<pic:pic ", r#"<pic:pic mc:MustUnderstand="w14" "#),
    ] {
        let body = format!("<w:p>{}</w:p>", picture.replace(from, to));
        match Document::from_bytes(images_package(&body)) {
            Err(Error::Unsupported(message)) => {
                assert!(message.contains("mc:MustUnderstand"), "{to}: {message}")
            }
            other => panic!("{to} gave {other:?}"),
        }
    }
    // An ignorable wrapper around pic:pic whose content mc:ProcessContent names is read
    // through; one that nothing names is left out, with the picture in it.
    let wrapped = picture
        .replace("<pic:pic ", "<w14:x><pic:pic ")
        .replace("</pic:pic>", "</pic:pic></w14:x>");
    let document = with_images(&format!(
        r#"<w:p mc:ProcessContent="w14:x">{wrapped}</w:p>"#
    ));
    let image = drawings(&document)[0]
        .picture()
        .and_then(|picture| picture.image());
    assert_eq!(image.map(|image| image.bytes()), Some(PNG_BYTES));
    let document = with_images(&format!("<w:p>{wrapped}</w:p>"));
    assert!(drawings(&document)[0].picture().is_none());

    // The same in Strict, on each element of each of the three namespaces.
    let strict = r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" mc:Ignorable="w14" conformance="strict"><w:body><w:p><w:r><w:drawing><wp:inline xmlns:wp="http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing"WP><wp:extent cx="2in" cy="1in"/><wp:docPr id="1" name="p"/><a:graphic xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"><a:graphicData uri="http://purl.oclc.org/ooxml/drawingml/picture"><pic:pic xmlns:pic="http://purl.oclc.org/ooxml/drawingml/picture"PIC><pic:blipFill><a:blip r:embed="rIdNone"A/></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body></w:document>"#;
    let must = r#" mc:MustUnderstand="w14""#;
    for at in ["WP", "PIC", "A"] {
        let mut xml = strict.replace(&format!("\"{at}>"), &format!("\"{must}>"));
        xml = xml.replace(&format!("\"{at}/>"), &format!("\"{must}/>"));
        for other in ["WP", "PIC", "A"] {
            xml = xml
                .replace(&format!("\"{other}>"), "\">")
                .replace(&format!("\"{other}/>"), "\"/>");
        }
        match Document::from_bytes(package(DOCUMENT, &xml, &[])) {
            Err(Error::Unsupported(message)) => {
                assert!(message.contains("mc:MustUnderstand"), "{at}: {message}")
            }
            other => panic!("{at} gave {other:?}"),
        }
    }
}

#[test]
fn reads_drawings_through_markup_compatibility_everywhere_they_are() {
    // From the review of #316: in a header as in the body, on a floating picture as on
    // one in the line, and for what Markup Compatibility refuses besides an
    // mc:MustUnderstand.
    let must = r#"mc:MustUnderstand="w14" "#;
    let refused = |document: Result<Document>, case: &str| match document {
        Err(Error::Unsupported(message)) => {
            assert!(message.contains("mc:MustUnderstand"), "{case}: {message}")
        }
        other => panic!("{case} gave {other:?}"),
    };
    // A picture in a header whose a:blip must be understood.
    let header = format!(
        r#"<w:hdr xmlns:w="{W}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" mc:Ignorable="w14"><w:p>{}</w:p></w:hdr>"#,
        inline_picture("rId1").replace("<a:blip ", &format!("<a:blip {must}"))
    );
    let header_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{IMAGE}" Target="media/image1.png"/></Relationships>"#
    );
    let package = files_package(
        r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdHeader"/></w:sectPr>"#,
        &image_relationships(),
        &[
            ("word/media/image1.png", PNG_BYTES),
            ("word/header1.xml", header.as_bytes()),
            ("word/_rels/header1.xml.rels", header_rels.as_bytes()),
        ],
        r#"<Default Extension="png" ContentType="image/png"/>"#,
    );
    refused(Document::from_bytes(package), "a header");
    // A floating picture whose wp:anchor must be understood.
    let anchored = floating_picture("rIdPng").replace("<wp:anchor ", &format!("<wp:anchor {must}"));
    refused(
        Document::from_bytes(images_package(&format!("<w:p>{anchored}</w:p>"))),
        "wp:anchor",
    );
    // A choice that requires wp is taken in a drawing, not its fallback.
    let position =
        |offset: i64| format!("<wp:positionV><wp:posOffset>{offset}</wp:posOffset></wp:positionV>");
    let chosen = bare_floating_picture("rIdPng").replace(
        &position(25400),
        &format!(
            r#"<mc:AlternateContent><mc:Choice Requires="wp">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
            position(12700),
            position(25400)
        ),
    );
    let document = with_images(&format!("<w:p>{chosen}</w:p>"));
    let anchor = drawings(&document)[0].anchor().unwrap();
    assert_eq!(anchor.vertical_offset(), Some(Pt(1.0)));
    // Below a:blip, a Requires that names an undeclared prefix and an attribute of the mc
    // namespace that Markup Compatibility does not define refuse the document.
    for (case, blip) in [
        (
            "Requires",
            r#"<a:blip r:embed="rIdPng"><mc:AlternateContent><mc:Choice Requires="zz"><a:extLst/></mc:Choice></mc:AlternateContent></a:blip>"#,
        ),
        ("mc:Foo", r#"<a:blip r:embed="rIdPng" mc:Foo="1"/>"#),
    ] {
        let picture = inline_picture("rIdPng").replace(r#"<a:blip r:embed="rIdPng"/>"#, blip);
        assert!(
            matches!(
                Document::from_bytes(images_package(&format!("<w:p>{picture}</w:p>"))),
                Err(Error::Malformed { .. })
            ),
            "{case}"
        );
    }
}

#[test]
#[cfg(feature = "pdf")]
fn lists_a_picture_s_outline_and_colour_effects_once() {
    // Issue #303: the IR's picture has no outline and no colour effects yet, so the
    // report says so, once per document; an outline of no fill and a blip with only
    // its extensions are nothing to list.
    let entries = |body: &str| -> Vec<String> {
        with_images(body)
            .to_layout_ir()
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .filter(|message| message.starts_with("a picture's"))
            .collect()
    };
    let picture = |line: &str, blip: &str| {
        inline_picture("rIdPng")
            .replace(
                r#"<a:blip r:embed="rIdPng"/>"#,
                &format!(r#"<a:blip r:embed="rIdPng">{blip}</a:blip>"#),
            )
            .replace(
                r#"<a:prstGeom prst="rect"/>"#,
                &format!(r#"<a:prstGeom prst="rect"/>{line}"#),
            )
    };
    let red = r#"<a:ln w="76200"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln>"#;
    let body = format!(
        "<w:p>{}{}</w:p>",
        picture(red, "<a:grayscl/>"),
        picture(red, r#"<a:lum bright="20000"/>"#)
    );
    assert_eq!(
        entries(&body),
        [
            "a picture's outline (a:ln) is not drawn, here and wherever else the document has one",
            "a picture's colour or transparency effects (a:blip, such as a:grayscl or a:lum) are not applied, here and wherever else the document has them",
        ]
    );
    let plain = picture("<a:ln><a:noFill/></a:ln>", "<a:extLst/>");
    assert!(entries(&format!("<w:p>{plain}</w:p>")).is_empty());
}

#[test]
#[cfg(feature = "pdf")]
fn lists_a_picture_s_effects_and_shape_once_but_no_value_that_changes_nothing() {
    // From the re-check of #326: the shadows, reflections, glows, soft edges, 3-D effects
    // and shapes Word's picture styles write have no place in the IR's picture yet. An
    // empty a:effectLst, a camera in front of the picture, 3-D without depth and colour
    // effects whose values change nothing (LibreOffice's fdo43573-2-min.docx has
    // <a:lum/>) are nothing to list.
    let entries = |geometry: &str, effects: &str, blip: &str| -> Vec<String> {
        let picture = inline_picture("rIdPng")
            .replace(
                r#"<a:blip r:embed="rIdPng"/>"#,
                &format!(r#"<a:blip r:embed="rIdPng">{blip}</a:blip>"#),
            )
            .replace(
                r#"<a:prstGeom prst="rect"/>"#,
                &format!("{geometry}{effects}"),
            );
        with_images(&format!("<w:p>{picture}</w:p>"))
            .to_layout_ir()
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .filter(|message| message.starts_with("a picture"))
            .collect()
    };
    let rect = r#"<a:prstGeom prst="rect"/>"#;
    let front = r#"<a:scene3d><a:camera prst="orthographicFront"/><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#;
    let effects = "a picture's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d) is not drawn, here and wherever else the document has one";
    for listed in [
        r#"<a:effectLst><a:outerShdw blurRad="50800" dist="38100" dir="2700000"><a:srgbClr val="000000"/></a:outerShdw></a:effectLst>"#,
        r#"<a:effectLst><a:softEdge rad="112500"/></a:effectLst>"#,
        r#"<a:effectDag><a:glow rad="63500"><a:srgbClr val="FF0000"/></a:glow></a:effectDag>"#,
        r#"<a:scene3d><a:camera prst="isometricRightUp"/><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#,
        r#"<a:scene3d><a:camera prst="orthographicFront"><a:rot lat="0" lon="1200000" rev="0"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#,
        r#"<a:scene3d><a:camera prst="orthographicFront"><a:rot lat="300000" lon="0" rev="0"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#,
        r#"<a:scene3d><a:camera prst="orthographicFront"><a:rot lat="0" lon="0" rev="60000"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d>"#,
        &format!("{front}<a:sp3d><a:bevelT/></a:sp3d>"),
        r#"<a:sp3d><a:bevelB w="12700" h="12700"/></a:sp3d>"#,
        r#"<a:sp3d extrusionH="76200"/>"#,
        r#"<a:sp3d contourW="12700"/>"#,
    ] {
        assert_eq!(entries(rect, listed, ""), [effects], "{listed}");
    }
    let shape = "a picture cut to a shape (a:prstGeom other than rect, or a:custGeom) is drawn whole as a rectangle, here and wherever else the document has one";
    for geometry in [
        r#"<a:prstGeom prst="ellipse"/>"#,
        r#"<a:custGeom><a:pathLst/></a:custGeom>"#,
    ] {
        assert_eq!(entries(geometry, "", ""), [shape], "{geometry}");
    }
    let colour = "a picture's colour or transparency effects (a:blip, such as a:grayscl or a:lum) are not applied, here and wherever else the document has them";
    for blip in [
        "<a:grayscl/>",
        r#"<a:duotone><a:srgbClr val="000000"/><a:srgbClr val="FFFFFF"/></a:duotone>"#,
        r#"<a:alphaModFix amt="99000"/>"#,
        r#"<a:alphaModFix amt="50%"/>"#,
        r#"<a:lum bright="20000"/>"#,
        r#"<a:lum contrast="-20000"/>"#,
        r#"<a:hsl hue="0" sat="50000" lum="0"/>"#,
        r#"<a:hsl lum="10000"/>"#,
        r#"<a:hsl hue="5400000"/>"#,
    ] {
        assert_eq!(entries(rect, "", blip), [colour], "{blip}");
    }
    // Office writes the camera with a rotation of zeros into the effect styles of themes.
    let nothing = entries(
        rect,
        r#"<a:effectLst/><a:effectDag/><a:scene3d><a:camera prst="orthographicFront"><a:rot lat="0" lon="0" rev="0"/></a:camera><a:lightRig rig="threePt" dir="t"/></a:scene3d><a:sp3d extrusionH="0" contourW="0" prstMaterial="plastic"/>"#,
        r#"<a:lum/><a:lum bright="0" contrast="0"/><a:alphaModFix/><a:alphaModFix amt="100000"/><a:alphaModFix amt="100%"/><a:hsl hue="0" sat="0" lum="0"/>"#,
    );
    assert!(nothing.is_empty(), "{nothing:?}");
    assert!(entries(rect, front, "").is_empty());
}

#[test]
#[cfg(feature = "pdf")]
fn lists_a_border_around_a_picture_in_the_line_only() {
    // From the re-check of #326 (POI's bug59058.docx has a border around each of its
    // pictures, alone in their runs): a border around a run surrounds a picture in the
    // line, but not one that floats.
    let entries = |picture: String| -> Vec<String> {
        let run = picture.replacen(
            "<w:r>",
            r#"<w:r><w:rPr><w:bdr w:val="single" w:sz="6" w:color="CCCCCC"/></w:rPr>"#,
            1,
        );
        with_images(&format!("<w:p>{run}</w:p>"))
            .to_layout_ir()
            .left_out()
            .iter()
            .map(|entry| entry.message().to_owned())
            .filter(|message| message.starts_with("borders"))
            .collect()
    };
    assert_eq!(
        entries(inline_picture("rIdPng")),
        ["borders around text (w:bdr) are not drawn, here and wherever else the document has them"]
    );
    assert!(entries(floating_picture("rIdPng")).is_empty());
}

#[test]
fn reads_the_side_text_wraps_on_around_a_floating_picture() {
    let sides = [
        ("bothSides", WrapSide::BothSides),
        ("left", WrapSide::Left),
        ("right", WrapSide::Right),
        ("largest", WrapSide::Largest),
    ];
    let kinds = [
        ("wrapSquare", WrapKind::Square),
        ("wrapTight", WrapKind::Tight),
        ("wrapThrough", WrapKind::Through),
    ];
    let read = |wrap: &str| {
        let document = with_images(&format!("<w:p>{}</w:p>", wrapped_picture("rIdPng", wrap)));
        let anchor = drawings(&document)[0].anchor().unwrap();
        ((anchor.wrap(), anchor.wrap_side()), reported(&document))
    };
    for (element, kind) in kinds {
        for (value, side) in sides {
            let wrap = format!(r#"<wp:{element} wrapText="{value}"/>"#);
            assert_eq!(
                read(&wrap),
                ((Some(kind), Some(side)), Vec::new()),
                "{wrap}"
            );
        }
        // Not written, though ECMA-376 requires it, the side is not known; a value that is
        // not one of ST_WrapText, such as VML's `both`, is reported and read as not written.
        let bare = format!("<wp:{element}/>");
        assert_eq!(read(&bare), ((Some(kind), None), Vec::new()), "{bare}");
        let odd = format!(r#"<wp:{element} wrapText="both"/>"#);
        assert_eq!(
            read(&odd),
            (
                (Some(kind), None),
                vec![format!(
                    r#"wp:{element} wrapText="both" is not valid; it is ignored"#
                )]
            )
        );
    }
    // Wrapping without sides has none, and of two wrap elements the last counts, its side
    // with it.
    assert_eq!(
        read("<wp:wrapTopAndBottom/>"),
        ((Some(WrapKind::TopAndBottom), None), Vec::new())
    );
    assert_eq!(
        read(r#"<wp:wrapSquare wrapText="left"/><wp:wrapNone/>"#),
        ((Some(WrapKind::None), None), Vec::new())
    );
    assert_eq!(
        read(r#"<wp:wrapSquare wrapText="left"/><wp:wrapTopAndBottom/>"#),
        ((Some(WrapKind::TopAndBottom), None), Vec::new())
    );
    assert_eq!(
        read(r#"<wp:wrapTopAndBottom/><wp:wrapTight wrapText="right"/>"#),
        ((Some(WrapKind::Tight), Some(WrapSide::Right)), Vec::new())
    );
}

/// A wrapping polygon as the readers give it: its points, and whether it was edited.
pub(super) type PolygonRead = Option<(Vec<(i64, i64)>, bool)>;

/// A `wp:wrapPolygon` with this `edited` (as written, none when empty) of these points,
/// the first being its `wp:start`.
fn wrap_polygon_xml(edited: &str, points: &[(&str, &str)]) -> String {
    let edited = if edited.is_empty() {
        String::new()
    } else {
        format!(r#" edited="{edited}""#)
    };
    let ((x, y), rest) = points.split_first().unwrap();
    let rest: String = rest
        .iter()
        .map(|(x, y)| format!(r#"<wp:lineTo x="{x}" y="{y}"/>"#))
        .collect();
    format!(r#"<wp:wrapPolygon{edited}><wp:start x="{x}" y="{y}"/>{rest}</wp:wrapPolygon>"#)
}

/// The wrapping polygon of the first drawing of a paragraph with the picture
/// [`wrapped_picture`] writes around `wrap`, as its points and `edited`, with what the
/// document reports as it opens.
fn read_wrap_polygon(wrap: &str) -> (PolygonRead, Vec<String>) {
    let document = with_images(&format!("<w:p>{}</w:p>", wrapped_picture("rIdPng", wrap)));
    let polygon = drawings(&document)[0]
        .wrap_polygon()
        .map(|polygon| (polygon.points().to_vec(), polygon.edited()));
    (polygon, reported(&document))
}

const TRIANGLE: [(&str, &str); 4] = [("0", "0"), ("0", "21600"), ("21600", "10800"), ("0", "0")];

#[test]
fn reads_the_wrapping_polygon_of_a_floating_picture_wrapped_tight_or_through() {
    let points = vec![(0, 0), (0, 21_600), (21_600, 10_800), (0, 0)];
    for element in ["wrapTight", "wrapThrough"] {
        for (edited, expected) in [("1", true), ("true", true), ("0", false), ("", false)] {
            let wrap = format!(
                r#"<wp:{element} wrapText="bothSides">{}</wp:{element}>"#,
                wrap_polygon_xml(edited, &TRIANGLE)
            );
            assert_eq!(
                read_wrap_polygon(&wrap),
                (Some((points.clone(), expected)), Vec::new()),
                "{wrap}"
            );
        }
    }
    // Points may lie outside the frame, as Word writes them for a picture, and keep their
    // order; the start is first whatever the order of the elements.
    let outside = [
        ("-21", "0"),
        ("-21", "21600"),
        ("21621", "21600"),
        ("21621", "0"),
    ];
    let wrap = format!(
        r#"<wp:wrapTight wrapText="bothSides">{}</wp:wrapTight>"#,
        wrap_polygon_xml("0", &outside)
    );
    assert_eq!(
        read_wrap_polygon(&wrap),
        (
            Some((
                vec![(-21, 0), (-21, 21_600), (21_621, 21_600), (21_621, 0)],
                false
            )),
            Vec::new()
        )
    );
    let late_start = r#"<wp:wrapTight wrapText="bothSides"><wp:wrapPolygon edited="1"><wp:lineTo x="1" y="2"/><wp:start x="3" y="4"/><wp:lineTo x="5" y="6"/></wp:wrapPolygon></wp:wrapTight>"#;
    assert_eq!(
        read_wrap_polygon(late_start),
        (Some((vec![(3, 4), (1, 2), (5, 6)], true)), Vec::new())
    );
}

#[test]
fn reads_no_wrapping_polygon_of_a_picture_not_wrapped_tight_or_through() {
    let polygon = wrap_polygon_xml("1", &TRIANGLE);
    // Only the wrap element that decides how text wraps counts: the last.
    for wrap in [
        format!(r#"<wp:wrapSquare wrapText="bothSides">{polygon}</wp:wrapSquare>"#),
        format!(r#"<wp:wrapNone>{polygon}</wp:wrapNone>"#),
        format!(r#"<wp:wrapTopAndBottom>{polygon}</wp:wrapTopAndBottom>"#),
        format!(
            r#"<wp:wrapTight wrapText="bothSides">{polygon}</wp:wrapTight><wp:wrapSquare wrapText="bothSides"/>"#
        ),
        // Tight without a polygon, and a polygon without a start.
        r#"<wp:wrapTight wrapText="bothSides"/>"#.to_owned(),
        r#"<wp:wrapTight wrapText="bothSides"><wp:wrapPolygon edited="1"><wp:lineTo x="0" y="0"/><wp:lineTo x="1" y="1"/><wp:lineTo x="2" y="0"/></wp:wrapPolygon></wp:wrapTight>"#.to_owned(),
        String::new(),
    ] {
        assert_eq!(read_wrap_polygon(&wrap), (None, Vec::new()), "{wrap}");
    }
    let wrap = format!(
        r#"<wp:wrapSquare wrapText="bothSides"/><wp:wrapThrough wrapText="bothSides">{polygon}</wp:wrapThrough>"#
    );
    assert_eq!(
        read_wrap_polygon(&wrap).0.map(|polygon| polygon.1),
        Some(true)
    );
    // A picture in the line has none, wherever a polygon is written.
    let document = with_images(&format!(
        "<w:p>{}</w:p>",
        inline_picture("rIdPng").replace(
            "<wp:docPr",
            &format!("<wp:wrapTight>{polygon}</wp:wrapTight><wp:docPr")
        )
    ));
    assert!(drawings(&document)[0].wrap_polygon().is_none());
    let document = with_images(&format!("<w:p>{}</w:p>", floating_picture("rIdPng")));
    assert!(drawings(&document)[0].wrap_polygon().is_none());
}

#[test]
fn reads_no_wrapping_polygon_of_fewer_than_three_points() {
    let wrap = |points: &[(&str, &str)]| {
        format!(
            r#"<wp:wrapTight wrapText="bothSides">{}</wp:wrapTight>"#,
            wrap_polygon_xml("1", points)
        )
    };
    assert_eq!(read_wrap_polygon(&wrap(&[("0", "0")])), (None, Vec::new()));
    assert_eq!(
        read_wrap_polygon(&wrap(&[("0", "0"), ("5", "5")])),
        (None, Vec::new())
    );
    assert_eq!(
        read_wrap_polygon(&wrap(&[("0", "0"), ("5", "5"), ("0", "5")])).0,
        Some((vec![(0, 0), (5, 5), (0, 5)], true))
    );
}

#[test]
fn reports_each_value_of_a_wrapping_polygon_not_taken_and_reads_no_polygon() {
    let wrap = |points: &[(&str, &str)]| {
        format!(
            r#"<wp:wrapTight wrapText="bothSides">{}</wp:wrapTight>"#,
            wrap_polygon_xml("1", points)
        )
    };
    // A coordinate that is not a whole number, one with a unit or with whitespace around
    // it, and one beyond ST_Coordinate's range: each is reported once, and leaves no
    // polygon, which would else go round another outline. Every point is read, so that
    // every bad value is reported.
    assert_eq!(
        read_wrap_polygon(&wrap(&[
            ("0", "0"),
            ("1.5", "21600"),
            ("21600", "abc"),
            ("1in", " 3"),
            ("27273042316901", "0"),
        ])),
        (
            None,
            vec![
                r#"wp:lineTo x="1.5" is not valid; it is ignored"#.to_owned(),
                r#"wp:lineTo y="abc" is not valid; it is ignored"#.to_owned(),
                r#"wp:lineTo x="1in" is not valid; it is ignored"#.to_owned(),
                r#"wp:lineTo y=" 3" is not valid; it is ignored"#.to_owned(),
                r#"wp:lineTo x="27273042316901" is not valid; it is ignored"#.to_owned(),
            ]
        )
    );
    // One bad point among valid ones leaves no polygon either: the others would go round
    // an outline the file does not draw.
    assert_eq!(
        read_wrap_polygon(&wrap(&[
            ("0", "0"),
            ("0", "21600"),
            ("x", "5"),
            ("21600", "10800"),
            ("0", "0"),
        ])),
        (
            None,
            vec![r#"wp:lineTo x="x" is not valid; it is ignored"#.to_owned()]
        )
    );
    // A bad start counts as a bad point, and the largest coordinate in range is taken.
    assert_eq!(
        read_wrap_polygon(&wrap(&[("", "0"), ("1", "1"), ("2", "0")])),
        (
            None,
            vec![r#"wp:start x="" is not valid; it is ignored"#.to_owned()]
        )
    );
    assert_eq!(
        read_wrap_polygon(&wrap(&[
            ("27273042316900", "-27273042329600"),
            ("1", "1"),
            ("2", "0")
        ]))
        .0,
        Some((
            vec![(27_273_042_316_900, -27_273_042_329_600), (1, 1), (2, 0)],
            true
        ))
    );
    // A coordinate not written is no value to report, but leaves no polygon either; a
    // value of `edited` that is not a boolean is reported and the polygon read as not
    // edited.
    let missing = r#"<wp:wrapTight wrapText="bothSides"><wp:wrapPolygon edited="1"><wp:start x="0" y="0"/><wp:lineTo x="1"/><wp:lineTo x="2" y="0"/><wp:lineTo x="3" y="3"/></wp:wrapPolygon></wp:wrapTight>"#;
    assert_eq!(read_wrap_polygon(missing), (None, Vec::new()));
    let odd = format!(
        r#"<wp:wrapTight wrapText="bothSides">{}</wp:wrapTight>"#,
        wrap_polygon_xml("maybe", &TRIANGLE)
    );
    assert_eq!(
        read_wrap_polygon(&odd),
        (
            Some((vec![(0, 0), (0, 21_600), (21_600, 10_800), (0, 0)], false)),
            vec![r#"wp:wrapPolygon edited="maybe" is not valid; it is ignored"#.to_owned()]
        )
    );
}

#[test]
fn reads_no_wrapping_polygon_of_more_than_4096_points_and_reports_it_once() {
    let points = |n: usize| -> Vec<(String, String)> {
        (0..n)
            .map(|k| (k.to_string(), (k % 7).to_string()))
            .collect()
    };
    let wrap = |points: &[(String, String)]| {
        let borrowed: Vec<(&str, &str)> = points
            .iter()
            .map(|(x, y)| (x.as_str(), y.as_str()))
            .collect();
        format!(
            r#"<wp:wrapTight wrapText="bothSides">{}</wp:wrapTight>"#,
            wrap_polygon_xml("1", &borrowed)
        )
    };
    // 4096 points, the start and 4095 lines, are taken; one more is not.
    let (polygon, reports) = read_wrap_polygon(&wrap(&points(4096)));
    assert_eq!(polygon.map(|polygon| polygon.0.len()), Some(4096));
    assert!(reports.is_empty());
    assert_eq!(
        read_wrap_polygon(&wrap(&points(4097))),
        (
            None,
            vec![
                r#"wp:wrapPolygon points="more than 4096" is not valid; it is ignored"#.to_owned()
            ]
        )
    );
    // The elements are counted, not the points taken: a bad one among them does not hide
    // the excess, and its value is reported too.
    let mut bad = points(4097);
    bad[1].0 = "x".to_owned();
    assert_eq!(
        read_wrap_polygon(&wrap(&bad)),
        (
            None,
            vec![
                r#"wp:lineTo x="x" is not valid; it is ignored"#.to_owned(),
                r#"wp:wrapPolygon points="more than 4096" is not valid; it is ignored"#.to_owned(),
            ]
        )
    );
}

#[test]
fn reads_no_more_than_4097_points_of_a_wrapping_polygon_however_long_it_is() {
    let points = r#"<wp:lineTo x="1" y="2"/>"#.repeat(20_000);
    let wrap = format!(
        r#"<wp:wrapTight wrapText="bothSides"><wp:wrapPolygon edited="1"><wp:start x="0" y="0"/>{points}</wp:wrapPolygon></wp:wrapTight>"#
    );
    let document = with_images(&format!("<w:p>{}</w:p>", wrapped_picture("rIdPng", &wrap)));
    let drawing = drawings(&document)[0];
    crate::model::drawing::VALUE_BYTES.set(0);
    assert!(drawing.wrap_polygon().is_none());
    let read = crate::model::drawing::VALUE_BYTES.get();
    // The values `edited` and 4097 points of two one-digit coordinates, not 20,001.
    assert!(read <= 1 + 2 * 4097, "{read} bytes of values read");
}

#[test]
fn reads_the_wrapping_polygon_through_markup_compatibility() {
    // wp14 is not a namespace the reader implements: its choices are skipped, the
    // fallbacks read, at the wrap element and at the polygon in it.
    let wrap = format!(
        r#"<mc:AlternateContent xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"><mc:Choice Requires="wp14"><wp:wrapSquare wrapText="bothSides"/></mc:Choice><mc:Fallback><wp:wrapTight wrapText="bothSides"><mc:AlternateContent><mc:Choice Requires="wp14"><wp:wrapPolygon edited="0"><wp:start x="9" y="9"/><wp:lineTo x="9" y="10"/><wp:lineTo x="10" y="9"/></wp:wrapPolygon></mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></wp:wrapTight></mc:Fallback></mc:AlternateContent>"#,
        wrap_polygon_xml("1", &TRIANGLE)
    );
    assert_eq!(
        read_wrap_polygon(&wrap),
        (
            Some((vec![(0, 0), (0, 21_600), (21_600, 10_800), (0, 0)], true)),
            Vec::new()
        )
    );
}

#[test]
fn reads_whether_a_drawing_is_hidden() {
    // #592: wp:docPr's hidden (ECMA-376 Part 1, §20.4.2.5); a value Word does not take is
    // reported and read as not written.
    let with = |hidden: &str| {
        inline_picture("rIdPng").replace(
            r#"name="Picture 1""#,
            &format!(r#"name="Picture 1"{hidden}"#),
        )
    };
    let body = format!(
        "<w:p>{}{}{}{}{}</w:p>",
        with(r#" hidden="1""#),
        with(r#" hidden="true""#),
        with(r#" hidden="0""#),
        with(""),
        with(r#" hidden="maybe""#),
    );
    let document = with_images(&body);
    let hidden: Vec<bool> = drawings(&document)
        .iter()
        .map(|drawing| drawing.is_hidden())
        .collect();
    assert_eq!(hidden, [true, true, false, false, false]);
    assert_eq!(
        reported(&document),
        [r#"wp:docPr hidden="maybe" is not valid; it is ignored"#]
    );
}
