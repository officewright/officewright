//! Drawings in runs (`w:drawing`, ECMA-376 Part 1, §20.4): their frame, in the line or
//! floating, and the picture they show, read from the kept XML when asked for.

use std::sync::Arc;

use officewright_core::Pt;

use super::properties::xml_enum;
use super::shape::LineShape;
use super::text_box::TextBox;
use super::xml::{Element, Span};
use super::{Document, ImageData, Names};
use crate::docx::properties::Report;

/// EMUs (English Metric Units) to a point.
const EMU_PER_POINT: f64 = 12_700.0;

/// The range of ST_Coordinate, in EMUs, which every length of a drawing is within.
const COORDINATES: std::ops::RangeInclusive<f64> = -27_273_042_329_600.0..=27_273_042_316_900.0;

/// A drawing in a run (`w:drawing`): a frame in the line (`wp:inline`) or floating
/// (`wp:anchor`), and what it shows. Pictures and text boxes are read; other shapes,
/// charts and other graphics show as neither, and [`to_xml`](Self::to_xml) gives them as
/// written.
///
/// ```
/// # fn main() -> officewright_doc::Result<()> {
/// use officewright_core::Pt;
/// use officewright_doc::{Block, Document, RunContent};
///
/// let document = Document::open("tests/data/picture.docx")?;
/// let mut pictures = Vec::new();
/// for section in document.sections() {
///     for block in section.blocks() {
///         let Block::Paragraph(paragraph) = block else {
///             continue;
///         };
///         for item in paragraph.runs().flat_map(|run| run.content()) {
///             let RunContent::Drawing(drawing) = item else {
///                 continue;
///             };
///             // A picture shows its image; a shape, chart or group is there as XML.
///             let image = drawing.picture().and_then(|picture| picture.image());
///             pictures.push((
///                 drawing.width(),
///                 drawing.height(),
///                 image.map(|image| image.content_type().to_owned()),
///             ));
///         }
///     }
/// }
/// assert_eq!(
///     pictures,
///     [(Some(Pt(72.0)), Some(Pt(36.0)), Some("image/png".to_owned()))]
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Drawing<'a> {
    document: &'a Document,
    element: Span,
    image: Option<u32>,
    /// Whether its text box was read.
    text_boxes: bool,
}

impl<'a> Drawing<'a> {
    pub(crate) fn new(
        document: &'a Document,
        element: Span,
        image: Option<u32>,
        text_boxes: bool,
    ) -> Self {
        Self {
            document,
            element,
            image,
            text_boxes,
        }
    }

    /// The drawing as written, `w:drawing` and everything in it, as XML with the
    /// namespace declarations it needs; the content of its text box, which
    /// [`text_box`](Self::text_box) gives, is an empty `w:txbxContent` there.
    pub fn to_xml(self) -> String {
        self.document.element(self.element).to_xml()
    }

    /// The frame: its `wp:inline` or `wp:anchor`.
    fn frame(self) -> Option<Element<'a>> {
        frame(self.document.element(self.element), &self.document.names)
    }

    /// Whether the drawing sits in the line of text (`wp:inline`), not floating.
    pub fn is_inline(self) -> bool {
        self.frame()
            .is_some_and(|frame| frame.is(&self.document.names.wp, "inline"))
    }

    /// Whether it is hidden (`wp:docPr`'s `hidden`, ECMA-376 Part 1, §20.4.2.5). Word's
    /// reference of `word-rules/E-hidden-drawings.docx` shows no floating drawing so
    /// marked, and moves no text around one; in the line it still draws a picture, and a
    /// text box's text without its fill and outline, and gives a shape its room. The
    /// frame's own `hidden` (on `wp:anchor`) changes nothing there.
    pub fn is_hidden(self) -> bool {
        self.frame()
            .is_some_and(|frame| hidden(frame, &self.document.names, &mut |_, _, _| {}))
    }

    /// The width of its frame (`wp:extent`'s `cx`).
    pub fn width(self) -> Option<Pt> {
        extent(self.frame()?, &self.document.names, "cx", &mut |_, _, _| {})
    }

    /// The height of its frame (`wp:extent`'s `cy`).
    pub fn height(self) -> Option<Pt> {
        extent(self.frame()?, &self.document.names, "cy", &mut |_, _, _| {})
    }

    /// How far effects such as shadows reach beyond the frame on each side
    /// (`wp:effectExtent`); 0 on each side not written.
    pub fn effect_extent(self) -> Offsets {
        self.frame().map_or_else(Offsets::default, |frame| {
            effect_extent(frame, &self.document.names, &mut |_, _, _| {})
        })
    }

    /// The picture it shows (`pic:pic` in its `a:graphicData`), if it shows one; a
    /// group, a shape or a chart shows none, even when a picture is among its parts.
    pub fn picture(self) -> Option<Picture<'a>> {
        let picture = picture(self.document.element(self.element), &self.document.names)?;
        Some(Picture {
            document: self.document,
            element: picture,
            image: self.image,
        })
    }

    /// Where a floating drawing is and how text wraps around it; none for a drawing in the
    /// line.
    pub fn anchor(self) -> Option<Anchor> {
        let names = &self.document.names;
        let frame = self.frame().filter(|frame| frame.is(&names.wp, "anchor"))?;
        Some(anchor(frame, names, &mut |_, _, _| {}))
    }

    /// The outline text goes around when the drawing floats wrapped tight or through
    /// ([`WrapKind::Tight`], [`WrapKind::Through`]): the `wp:wrapPolygon` of its
    /// `wp:wrapTight` or `wp:wrapThrough`. None for a drawing in the line, wrapped any
    /// other way (a `wp:wrapPolygon` elsewhere is not read), or without a polygon Word
    /// would take: no `wp:start`, fewer than 3 points in all, more than 4096, or a
    /// coordinate that is missing, not a whole number or beyond ST_Coordinate's range.
    pub fn wrap_polygon(self) -> Option<WrapPolygon> {
        let names = &self.document.names;
        let frame = self.frame().filter(|frame| frame.is(&names.wp, "anchor"))?;
        wrap_polygon(frame, names, &mut |_, _, _| {})
    }

    /// The text box it shows (`wps:wsp` with `wps:txbx` or `wps:linkedTxbx` in its
    /// `a:graphicData`), if it shows one; none for one in a text box or a note, which
    /// Word allows nowhere there and the document leaves out as it opens.
    pub fn text_box(self) -> Option<TextBox<'a>> {
        if !self.text_boxes {
            return None;
        }
        TextBox::in_drawing(self.document, self.document.element(self.element))
    }

    /// The straight line it shows (`wps:wsp` whose `a:prstGeom` is `line` or
    /// `straightConnector1`, and which holds no text), if it shows one.
    pub fn line(self) -> Option<LineShape<'a>> {
        LineShape::in_drawing(self.document, self.document.element(self.element))
    }

    /// Whether it shows a DrawingML shape without text (`wps:wsp` without `wps:txbx` or
    /// `wps:linkedTxbx`).
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn is_shape(self) -> bool {
        let names = &self.document.names;
        shape(self.document.element(self.element), names).is_some_and(|shape| {
            child(shape, names, &[names.wps], "txbx").is_none()
                && child(shape, names, &[names.wps], "linkedTxbx").is_none()
        })
    }
}

/// A picture (`pic:pic`): an image, cropped, turned and mirrored.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    document: &'a Document,
    element: Element<'a>,
    image: Option<u32>,
}

impl std::fmt::Debug for Picture<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("image", &self.image)
            .field("crop", &self.crop())
            .field("rotation", &self.rotation())
            .field("flip_horizontal", &self.flip_horizontal())
            .field("flip_vertical", &self.flip_vertical())
            .finish_non_exhaustive()
    }
}

impl<'a> Picture<'a> {
    /// The image it shows, from the package; none when the package does not have it or
    /// it is linked from outside the package.
    pub fn image(self) -> Option<Image<'a>> {
        let data = self
            .document
            .images
            .get(usize::try_from(self.image?).ok()?)?;
        Some(Image { data })
    }

    /// Where its image is among the document's images, so that pictures of one image
    /// share it.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn image_index(self) -> Option<u32> {
        self.image
    }

    /// The part of the image shown (`a:srcRect` of `pic:blipFill`); none for all of it.
    pub fn crop(self) -> Option<Crop> {
        crop(self.element, &self.document.names, &mut |_, _, _| {})
    }

    fn child(self, namespaces: &[Option<super::xml::Sym>], name: &str) -> Option<Element<'a>> {
        child(self.element, &self.document.names, namespaces, name)
    }

    /// Whether its outline (`a:ln` of `pic:spPr`) draws a line: one filled other than
    /// with `a:noFill`. The layout does not draw it yet.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn has_outline(self) -> bool {
        let names = &self.document.names;
        self.child(&names.pic, "spPr")
            .and_then(|shape| child(shape, names, &names.a, "ln"))
            .is_some_and(|line| {
                line.children_through_alternates(names.mc).any(|fill| {
                    matches!(
                        fill.local_in(&names.a),
                        Some("solidFill" | "gradFill" | "pattFill")
                    )
                })
            })
    }

    /// Whether its image is changed in colour or transparency: an effect of `a:blip`, such
    /// as `a:grayscl` or `a:lum`, but not its `a:extLst` and not an effect whose values
    /// change nothing. The layout does not apply them yet.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn has_color_effects(self) -> bool {
        has_color_effects(self.element, &self.document.names, &mut |_, _, _| {})
    }

    /// Whether it has a shadow, a reflection, a glow, soft edges or a 3-D effect (an
    /// `a:effectLst` or `a:effectDag` that lists one, an `a:scene3d` that turns it, an
    /// `a:sp3d` that gives it a bevel, depth or contour, all of `pic:spPr`). The layout
    /// does not draw them yet.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn has_effects(self) -> bool {
        has_effects(self.element, &self.document.names, &mut |_, _, _| {})
    }

    /// Whether it is cut to a shape other than its rectangle: an `a:prstGeom` of
    /// `pic:spPr` other than `rect`, such as an oval or a rounded rectangle, or an
    /// `a:custGeom`. The layout does not cut it yet.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn is_shaped(self) -> bool {
        let names = &self.document.names;
        self.child(&names.pic, "spPr").is_some_and(|shape| {
            shape
                .children_through_alternates(names.mc)
                .any(|part| match part.local_in(&names.a) {
                    Some("prstGeom") => part.attribute(&[None], "prst") != Some("rect"),
                    Some("custGeom") => true,
                    _ => false,
                })
        })
    }

    /// The rotation clockwise, in degrees (`a:xfrm`'s `rot`, 60,000 to a degree).
    pub fn rotation(self) -> f64 {
        rotation(self.element, &self.document.names, &mut |_, _, _| {})
    }

    /// Whether it is mirrored left to right (`flipH`).
    pub fn flip_horizontal(self) -> bool {
        flip(
            self.element,
            &self.document.names,
            "flipH",
            &mut |_, _, _| {},
        )
    }

    /// Whether it is mirrored top to bottom (`flipV`).
    pub fn flip_vertical(self) -> bool {
        flip(
            self.element,
            &self.document.names,
            "flipV",
            &mut |_, _, _| {},
        )
    }
}

/// An image of the package, which every picture that shows it shares.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    data: &'a ImageData,
}

impl<'a> Image<'a> {
    pub(super) fn new(data: &'a ImageData) -> Self {
        Self { data }
    }

    /// The content type of its part, such as `image/png`.
    pub fn content_type(self) -> &'a str {
        &self.data.content_type
    }

    /// The file as the package holds it.
    pub fn bytes(self) -> &'a [u8] {
        &self.data.bytes
    }

    /// The bytes, shared rather than copied.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn shared(self) -> Arc<[u8]> {
        Arc::clone(&self.data.bytes)
    }
}

/// Lengths on the four sides of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Offsets {
    pub(super) left: Pt,
    pub(super) top: Pt,
    pub(super) right: Pt,
    pub(super) bottom: Pt,
}

impl Offsets {
    /// At the left.
    pub fn left(&self) -> Pt {
        self.left
    }

    /// At the top.
    pub fn top(&self) -> Pt {
        self.top
    }

    /// At the right.
    pub fn right(&self) -> Pt {
        self.right
    }

    /// At the bottom.
    pub fn bottom(&self) -> Pt {
        self.bottom
    }
}

/// The part of an image a picture shows: how much is cut off on each side, as a share
/// of the image's size (0.1 is a tenth); negative values add room.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Crop {
    pub(super) left: f64,
    pub(super) top: f64,
    pub(super) right: f64,
    pub(super) bottom: f64,
}

impl Crop {
    /// This crop; none when it leaves the whole image as it is, as the empty `a:srcRect`
    /// does that Word writes into pictures nothing is cut off.
    pub(super) fn unless_whole(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }

    /// At the left.
    pub fn left(&self) -> f64 {
        self.left
    }

    /// At the top.
    pub fn top(&self) -> f64 {
        self.top
    }

    /// At the right.
    pub fn right(&self) -> f64 {
        self.right
    }

    /// At the bottom.
    pub fn bottom(&self) -> f64 {
        self.bottom
    }
}

/// Where a floating drawing is (`wp:anchor`), and how text wraps around it. With the
/// anchor's `simplePos` on, the position is `wp:simplePos`, measured from the page's top
/// left corner, in place of `wp:positionH` and `wp:positionV` (ECMA-376 Part 1,
/// §20.4.2.3).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Anchor {
    pub(super) horizontal_reference: Option<HorizontalReference>,
    pub(super) horizontal_align: Option<AnchorHorizontalAlign>,
    pub(super) horizontal_offset: Option<Pt>,
    pub(super) vertical_reference: Option<VerticalReference>,
    pub(super) vertical_align: Option<AnchorVerticalAlign>,
    pub(super) vertical_offset: Option<Pt>,
    pub(super) wrap: Option<WrapKind>,
    pub(super) wrap_side: Option<WrapSide>,
    pub(super) behind_text: bool,
    pub(super) layout_in_cell: bool,
    pub(super) allow_overlap: bool,
    pub(super) z_order: u32,
    pub(super) distances: Offsets,
}

impl Anchor {
    /// What the position across the page is measured from (`wp:positionH`'s
    /// `relativeFrom`).
    pub fn horizontal_reference(&self) -> Option<HorizontalReference> {
        self.horizontal_reference
    }

    /// Where it is across, by alignment (`wp:align`).
    pub fn horizontal_align(&self) -> Option<AnchorHorizontalAlign> {
        self.horizontal_align
    }

    /// Where it is across, by offset (`wp:posOffset`).
    pub fn horizontal_offset(&self) -> Option<Pt> {
        self.horizontal_offset
    }

    /// What the position down the page is measured from (`wp:positionV`'s
    /// `relativeFrom`).
    pub fn vertical_reference(&self) -> Option<VerticalReference> {
        self.vertical_reference
    }

    /// Where it is down, by alignment (`wp:align`).
    pub fn vertical_align(&self) -> Option<AnchorVerticalAlign> {
        self.vertical_align
    }

    /// Where it is down, by offset (`wp:posOffset`).
    pub fn vertical_offset(&self) -> Option<Pt> {
        self.vertical_offset
    }

    /// How text wraps around it.
    pub fn wrap(&self) -> Option<WrapKind> {
        self.wrap
    }

    /// On which of its sides text wrapped square, tight or through goes (`wrapText` of
    /// `wp:wrapSquare`, `wp:wrapTight` or `wp:wrapThrough`; VML's `side` of `w10:wrap`).
    pub fn wrap_side(&self) -> Option<WrapSide> {
        self.wrap_side
    }

    /// Whether it is behind the text (`behindDoc`).
    pub fn behind_text(&self) -> bool {
        self.behind_text
    }

    /// Whether, anchored in a table cell, it is placed within the cell (`layoutInCell`,
    /// which the standard requires; taken as on when missing).
    pub fn layout_in_cell(&self) -> bool {
        self.layout_in_cell
    }

    /// Whether it may overlap other floating objects (`allowOverlap`, which the standard
    /// requires; taken as on when missing).
    pub fn allow_overlap(&self) -> bool {
        self.allow_overlap
    }

    /// Its place in the stack of floating objects, higher in front (`relativeHeight`).
    pub fn z_order(&self) -> u32 {
        self.z_order
    }

    /// The space kept free between it and wrapping text (`distL` and the others).
    pub fn distances(&self) -> Offsets {
        self.distances
    }
}

xml_enum! {
    /// What a floating drawing's position across the page is measured from (ST_RelFromH).
    HorizontalReference {
        Character = "character",
        Column = "column",
        InsideMargin = "insideMargin",
        LeftMargin = "leftMargin",
        Margin = "margin",
        OutsideMargin = "outsideMargin",
        Page = "page",
        RightMargin = "rightMargin",
    }
}

xml_enum! {
    /// What a floating drawing's position down the page is measured from (ST_RelFromV).
    VerticalReference {
        BottomMargin = "bottomMargin",
        InsideMargin = "insideMargin",
        Line = "line",
        Margin = "margin",
        OutsideMargin = "outsideMargin",
        Page = "page",
        Paragraph = "paragraph",
        TopMargin = "topMargin",
    }
}

xml_enum! {
    /// How a floating drawing is aligned across (ST_AlignH).
    AnchorHorizontalAlign {
        Left = "left",
        Right = "right",
        Center = "center",
        Inside = "inside",
        Outside = "outside",
    }
}

xml_enum! {
    /// How a floating drawing is aligned down (ST_AlignV).
    AnchorVerticalAlign {
        Top = "top",
        Bottom = "bottom",
        Center = "center",
        Inside = "inside",
        Outside = "outside",
    }
}

/// How text wraps around a floating drawing (the `wp:wrap*` element of `wp:anchor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WrapKind {
    /// No wrapping: the drawing floats over or behind the text (`wp:wrapNone`).
    None,
    /// Around its frame (`wp:wrapSquare`).
    Square,
    /// Around its outline (`wp:wrapTight`).
    Tight,
    /// Around its outline and through its holes (`wp:wrapThrough`).
    Through,
    /// Above and below, nothing beside it (`wp:wrapTopAndBottom`).
    TopAndBottom,
}

xml_enum! {
    /// On which sides of a floating drawing wrapping text goes (ST_WrapText).
    WrapSide {
        BothSides = "bothSides",
        Left = "left",
        Right = "right",
        Largest = "largest",
    }
}

/// The most points of a wrapping polygon the readers take, the start included. Word's
/// own polygons have a few dozen, and the layout's work on each line of wrapping text
/// grows with the points of every polygon it goes around, so a polygon of more is read
/// as not written, which wraps text around the frame.
pub(super) const MAX_WRAP_POINTS: usize = 4096;

/// The outline that text wrapped tight or through goes around: the points of a closed
/// polygon, in order, the first being where it starts (`wp:wrapPolygon` with its
/// `wp:start` and `wp:lineTo`s, ECMA-376 Part 1, §20.4.2.16, §20.4.2.14 and §20.4.2.9; of
/// VML, the `wrapcoords` of the shape, which Office writes as the same pairs).
///
/// ECMA-376 gives the coordinates in EMUs; Office reads them in a fixed space of 21600 by
/// 21600 over the frame instead (MS-OI29500's notes on §20.4.2.9 and §20.4.2.14), whose
/// origin is the frame's top left corner, so that `x / 21600` and `y / 21600` are shares of
/// its width and height. A point may lie outside the frame. A polygon has at least 3
/// points and at most 4096.
///
/// ```
/// # fn main() -> officewright_doc::Result<()> {
/// use officewright_doc::{Block, Document, RunContent};
///
/// let document = Document::open("tests/data/wrap-polygon.docx")?;
/// let mut polygons = Vec::new();
/// for section in document.sections() {
///     for block in section.blocks() {
///         let Block::Paragraph(paragraph) = block else {
///             continue;
///         };
///         for item in paragraph.runs().flat_map(|run| run.content()) {
///             let RunContent::Drawing(drawing) = item else {
///                 continue;
///             };
///             polygons.extend(drawing.wrap_polygon());
///         }
///     }
/// }
/// assert_eq!(polygons.len(), 1);
/// // A triangle pointing right, closed on its start, as Word edits it.
/// assert_eq!(
///     polygons[0].points(),
///     [(0, 0), (0, 21600), (21600, 10800), (0, 0)]
/// );
/// assert!(polygons[0].edited());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct WrapPolygon {
    points: Vec<(i64, i64)>,
    edited: bool,
}

impl WrapPolygon {
    /// A polygon of these points, in order; none for fewer than 3. The readers take no
    /// more than [`MAX_WRAP_POINTS`] before they get here.
    pub(super) fn new(points: Vec<(i64, i64)>, edited: bool) -> Option<Self> {
        (points.len() >= 3).then_some(Self { points, edited })
    }

    /// Its points as `(x, y)`, the one it starts at first, in Office's space of 21600 by
    /// 21600 from the frame's top left corner: `x / 21600` is the share of the frame's
    /// width across and `y / 21600` that of its height down.
    pub fn points(&self) -> &[(i64, i64)] {
        &self.points
    }

    /// Whether the polygon was edited, which `wp:wrapPolygon`'s `edited` says; Word
    /// writes it off for the rectangle it makes of a picture on its own and on once the
    /// user has changed the outline. A VML `wrapcoords` has no such mark: it is false.
    pub fn edited(&self) -> bool {
        self.edited
    }
}

impl WrapKind {
    /// Whether text flows around the drawing: every kind but [`None`](Self::None).
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn wraps(self) -> bool {
        self != Self::None
    }
}

/// The first child of `element` of this name in `namespaces`, through
/// `mc:AlternateContent`.
pub(super) fn child<'a>(
    element: Element<'a>,
    names: &Names,
    namespaces: &[Option<super::xml::Sym>],
    name: &str,
) -> Option<Element<'a>> {
    element
        .children_through_alternates(names.mc)
        .find(|child| child.is(namespaces, name))
}

/// The frame of a `w:drawing`: its `wp:inline` or `wp:anchor`.
pub(super) fn frame<'a>(drawing: Element<'a>, names: &Names) -> Option<Element<'a>> {
    drawing
        .children_through_alternates(names.mc)
        .find(|child| child.is(&names.wp, "inline") || child.is(&names.wp, "anchor"))
}

/// The picture of a `w:drawing`: the `pic:pic` of its frame's `a:graphicData`.
pub(crate) fn picture<'a>(drawing: Element<'a>, names: &Names) -> Option<Element<'a>> {
    let graphic = child(frame(drawing, names)?, names, &names.a, "graphic")?;
    let data = child(graphic, names, &names.a, "graphicData")?;
    child(data, names, &names.pic, "pic")
}

/// The shape of a `w:drawing`, if it shows one: the `wps:wsp` of its frame's
/// `a:graphicData`.
pub(super) fn shape<'a>(drawing: Element<'a>, names: &Names) -> Option<Element<'a>> {
    let graphic = child(frame(drawing, names)?, names, &names.a, "graphic")?;
    let data = child(graphic, names, &names.a, "graphicData")?;
    child(data, names, &[names.wps], "wsp")
}

/// The relationship of the image a picture shows: its `a:blip`'s `r:embed`.
pub(crate) fn embedded_image<'a>(picture: Element<'a>, names: &Names) -> Option<&'a str> {
    let fill = child(picture, names, &names.pic, "blipFill")?;
    child(fill, names, &names.a, "blip")?.attribute(&names.r, "embed")
}

/// Reports the values of a drawing (`w:drawing`) that its readers do not take, as the
/// document opens; the readers read them again when asked for, as not written. Every
/// value of the frame and the picture that a reader reads is read here once, also one
/// the drawing does not use, such as the offset of an aligned position or `wp:simplePos`
/// with `simplePos` off; those that place a floating drawing, only when it floats.
pub(crate) fn check(drawing: Element<'_>, names: &Names, report: Report<'_>) {
    let Some(frame) = frame(drawing, names) else {
        return;
    };
    extent(frame, names, "cx", report);
    extent(frame, names, "cy", report);
    effect_extent(frame, names, report);
    hidden(frame, names, report);
    if frame.is(&names.wp, "anchor") {
        anchor(frame, names, report);
        wrap_polygon(frame, names, report);
    }
    if let Some(picture) = picture(drawing, names) {
        crop(picture, names, report);
        has_color_effects(picture, names, report);
        has_effects(picture, names, report);
        rotation(picture, names, report);
        flip(picture, names, "flipH", report);
        flip(picture, names, "flipV", report);
    }
}

#[cfg(test)]
thread_local! {
    /// The bytes of the attribute values [`attribute`] has given its readers on this
    /// thread, for tests of their cost.
    pub(crate) static VALUE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The value of `element`'s unqualified attribute `name` as `read` takes it; one it does
/// not take is reported and read as not written.
pub(super) fn value<'a, T>(
    element: Element<'a>,
    names: &Names,
    name: &str,
    read: impl FnOnce(&'a str) -> Option<T>,
    report: Report<'_>,
) -> Option<T> {
    attribute(element, names, (&[None], ""), name, read, report)
}

/// The value of `element`'s attribute `name` in `namespaces`, which messages give the
/// prefix of, as `read` takes it; one it does not take is reported and read as not
/// written.
pub(super) fn attribute<'a, T>(
    element: Element<'a>,
    names: &Names,
    (namespaces, prefix): (&[Option<super::xml::Sym>], &str),
    name: &str,
    read: impl FnOnce(&'a str) -> Option<T>,
    report: Report<'_>,
) -> Option<T> {
    let value = element.attribute(namespaces, name)?;
    #[cfg(test)]
    VALUE_BYTES.set(VALUE_BYTES.get() + value.len());
    let taken = read(value);
    if taken.is_none() {
        report(
            &qualified_name(element, names),
            &format!("{prefix}{name}"),
            value,
        );
    }
    taken
}

/// The text of `element` as `read` takes it; text it does not take is reported and read
/// as not written. Whitespace around the value is not taken, as for attributes: Office
/// takes atomic content only with its whitespace already normalized ([MS-OI29500]
/// 2.1.1 a), and Word does not open `word-rules/E-whitespace-align` or
/// `E-whitespace-pos-offset`, whose `wp:align` and `wp:posOffset` have whitespace around
/// their values (#243).
fn text<T>(
    element: Element<'_>,
    names: &Names,
    read: impl FnOnce(&str) -> Option<T>,
    report: Report<'_>,
) -> Option<T> {
    let text = element.text();
    let taken = read(&text);
    if taken.is_none() {
        report(&qualified_name(element, names), "", &text);
    }
    taken
}

/// The name of an element of a drawing, with the prefix messages give its namespace.
pub(super) fn qualified_name(element: Element<'_>, names: &Names) -> String {
    let prefix = [
        ("wp:", &names.wp[..]),
        ("a:", &names.a[..]),
        ("pic:", &names.pic[..]),
        ("wps:", &[names.wps][..]),
        ("v:", &names.v[..]),
        ("o:", &names.o[..]),
        ("w10:", &names.w10[..]),
    ]
    .into_iter()
    .find_map(|(prefix, namespaces)| element.local_in(namespaces).map(|_| prefix))
    .unwrap_or_default();
    format!("{prefix}{}", element.local_name())
}

/// Whether a frame's drawing is hidden ([`Drawing::is_hidden`]): its `wp:docPr`'s
/// `hidden`.
fn hidden(frame: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    child(frame, names, &names.wp, "docPr")
        .and_then(|properties| value(properties, names, "hidden", boolean, report))
        .unwrap_or(false)
}

/// A side of a frame (`wp:extent`'s `cx` or `cy`), which is not negative.
pub(super) fn extent(
    frame: Element<'_>,
    names: &Names,
    attribute: &str,
    report: Report<'_>,
) -> Option<Pt> {
    let extent = child(frame, names, &names.wp, "extent")?;
    value(
        extent,
        names,
        attribute,
        |value| coordinate(value).filter(|length| length.0 >= 0.0),
        report,
    )
}

/// How far effects reach beyond a frame on each side (`wp:effectExtent`); 0 on each side
/// not written.
pub(super) fn effect_extent(frame: Element<'_>, names: &Names, report: Report<'_>) -> Offsets {
    let Some(element) = child(frame, names, &names.wp, "effectExtent") else {
        return Offsets::default();
    };
    let mut side = |name| value(element, names, name, coordinate, report).unwrap_or_default();
    Offsets {
        left: side("l"),
        top: side("t"),
        right: side("r"),
        bottom: side("b"),
    }
}

/// Where a floating frame (`wp:anchor`) is and how text wraps around it.
pub(super) fn anchor(frame: Element<'_>, names: &Names, report: Report<'_>) -> Anchor {
    let mut anchor = Anchor {
        horizontal_reference: None,
        horizontal_align: None,
        horizontal_offset: None,
        vertical_reference: None,
        vertical_align: None,
        vertical_offset: None,
        wrap: None,
        wrap_side: None,
        behind_text: value(frame, names, "behindDoc", boolean, report).unwrap_or(false),
        layout_in_cell: value(frame, names, "layoutInCell", boolean, report).unwrap_or(true),
        allow_overlap: value(frame, names, "allowOverlap", boolean, report).unwrap_or(true),
        z_order: value(
            frame,
            names,
            "relativeHeight",
            |value| value.parse().ok(),
            report,
        )
        .unwrap_or(0),
        distances: Offsets {
            left: wrap_distance(frame, names, "distL", report),
            top: wrap_distance(frame, names, "distT", report),
            right: wrap_distance(frame, names, "distR", report),
            bottom: wrap_distance(frame, names, "distB", report),
        },
    };
    let simple_position = value(frame, names, "simplePos", boolean, report);
    for child in frame.children_through_alternates(names.mc) {
        match child.local_in(&names.wp) {
            Some("positionH") => {
                (
                    anchor.horizontal_reference,
                    anchor.horizontal_align,
                    anchor.horizontal_offset,
                ) = position(
                    child,
                    names,
                    HorizontalReference::from_xml,
                    AnchorHorizontalAlign::from_xml,
                    report,
                );
            }
            Some("positionV") => {
                (
                    anchor.vertical_reference,
                    anchor.vertical_align,
                    anchor.vertical_offset,
                ) = position(
                    child,
                    names,
                    VerticalReference::from_xml,
                    AnchorVerticalAlign::from_xml,
                    report,
                );
            }
            Some("wrapNone") => (anchor.wrap, anchor.wrap_side) = (Some(WrapKind::None), None),
            Some("wrapSquare") => {
                (anchor.wrap, anchor.wrap_side) =
                    (Some(WrapKind::Square), wrap_text(child, names, report))
            }
            Some("wrapTight") => {
                (anchor.wrap, anchor.wrap_side) =
                    (Some(WrapKind::Tight), wrap_text(child, names, report))
            }
            Some("wrapThrough") => {
                (anchor.wrap, anchor.wrap_side) =
                    (Some(WrapKind::Through), wrap_text(child, names, report))
            }
            Some("wrapTopAndBottom") => {
                (anchor.wrap, anchor.wrap_side) = (Some(WrapKind::TopAndBottom), None)
            }
            _ => {}
        }
    }
    // With simplePos on, the position is wp:simplePos, from the page's top left corner,
    // in place of wp:positionH and wp:positionV (§20.4.2.3).
    let simple = child(frame, names, &names.wp, "simplePos");
    let x = simple.and_then(|simple| value(simple, names, "x", coordinate, report));
    let y = simple.and_then(|simple| value(simple, names, "y", coordinate, report));
    if let (Some(true), Some(x), Some(y)) = (simple_position, x, y) {
        anchor.horizontal_reference = Some(HorizontalReference::Page);
        anchor.horizontal_align = None;
        anchor.horizontal_offset = Some(x);
        anchor.vertical_reference = Some(VerticalReference::Page);
        anchor.vertical_align = None;
        anchor.vertical_offset = Some(y);
    }
    anchor
}

/// The side text goes on around a floating frame wrapped square, tight or through: the
/// `wrapText` of its `wp:wrapSquare`, `wp:wrapTight` or `wp:wrapThrough`, which
/// ECMA-376 requires (Part 1, §20.4.2.17 to §20.4.2.19), of ST_WrapText (§20.4.3.7); none
/// when not written or not taken.
fn wrap_text(wrap: Element<'_>, names: &Names, report: Report<'_>) -> Option<WrapSide> {
    value(wrap, names, "wrapText", WrapSide::from_xml, report)
}

/// The polygon of a floating frame (`wp:anchor`) wrapped tight or through
/// ([`Drawing::wrap_polygon`]): the one in the wrap element that decides how text wraps,
/// the last of the frame's, as [`anchor`] reads it. Each coordinate is read, so that each
/// one not taken is reported, however many points are bad, and one bad point leaves no
/// polygon: leaving it out would change the outline the text goes around.
pub(super) fn wrap_polygon(
    frame: Element<'_>,
    names: &Names,
    report: Report<'_>,
) -> Option<WrapPolygon> {
    let wrap = frame
        .children_through_alternates(names.mc)
        .filter(|child| {
            matches!(
                child.local_in(&names.wp),
                Some("wrapNone" | "wrapSquare" | "wrapTight" | "wrapThrough" | "wrapTopAndBottom")
            )
        })
        .last()
        .filter(|wrap| wrap.is(&names.wp, "wrapTight") || wrap.is(&names.wp, "wrapThrough"))?;
    let polygon = child(wrap, names, &names.wp, "wrapPolygon")?;
    let edited = value(polygon, names, "edited", boolean, report).unwrap_or(false);
    // The start comes first, whatever the order of the elements (the standard puts it
    // first, and the points that follow are the `wp:lineTo`s).
    let start = child(polygon, names, &names.wp, "start")?;
    let line_tos = polygon
        .children_through_alternates(names.mc)
        .filter(|child| child.is(&names.wp, "lineTo"));
    let mut points = Vec::new();
    let mut elements = 0;
    let mut valid = true;
    // One past the most points, to know that there are more.
    for point in std::iter::once(start)
        .chain(line_tos)
        .take(MAX_WRAP_POINTS + 1)
    {
        elements += 1;
        let x = value(point, names, "x", wrap_coordinate, report);
        let y = value(point, names, "y", wrap_coordinate, report);
        match (x, y) {
            (Some(x), Some(y)) => points.push((x, y)),
            _ => valid = false,
        }
    }
    if elements > MAX_WRAP_POINTS {
        report(
            &qualified_name(polygon, names),
            "points",
            &format!("more than {MAX_WRAP_POINTS}"),
        );
        return None;
    }
    if valid {
        WrapPolygon::new(points, edited)
    } else {
        None
    }
}

/// A coordinate of a wrapping polygon (`wp:start`'s and `wp:lineTo`'s `x` and `y`): a
/// whole number within ST_Coordinate's range, in the space of 21600 by 21600 Office reads
/// them in ([`WrapPolygon`]). One with a unit, which Strict allows, is not a whole number
/// and is not taken.
pub(super) fn wrap_coordinate(value: &str) -> Option<i64> {
    let coordinate = value.parse::<i64>().ok()?;
    COORDINATES
        .contains(&(coordinate as f64))
        .then_some(coordinate)
}

/// A distance a floating frame keeps from wrapping text (`distL` and the others); none
/// when not written or not taken. ST_WrapDistance is unsigned: a negative one is not one.
fn wrap_distance(frame: Element<'_>, names: &Names, name: &str, report: Report<'_>) -> Pt {
    value(
        frame,
        names,
        name,
        |value| coordinate(value).filter(|length| length.0 >= 0.0),
        report,
    )
    .unwrap_or_default()
}

/// The base, alignment and offset of a position (`wp:positionH` or `wp:positionV`).
fn position<R, A>(
    position: Element<'_>,
    names: &Names,
    reference: impl FnOnce(&str) -> Option<R>,
    align: impl FnOnce(&str) -> Option<A>,
    report: Report<'_>,
) -> (Option<R>, Option<A>, Option<Pt>) {
    let reference = value(position, names, "relativeFrom", reference, report);
    let align = child(position, names, &names.wp, "align")
        .and_then(|element| text(element, names, align, report));
    let offset = child(position, names, &names.wp, "posOffset")
        .and_then(|element| text(element, names, coordinate, report));
    (reference, align, offset)
}

/// The part of its image a picture shows (`a:srcRect` of `pic:blipFill`); none for all
/// of it.
fn crop(picture: Element<'_>, names: &Names, report: Report<'_>) -> Option<Crop> {
    let rect = child(picture, names, &names.pic, "blipFill")
        .and_then(|fill| child(fill, names, &names.a, "srcRect"))?;
    let mut side = |name| value(rect, names, name, percentage, report).unwrap_or(0.0);
    Crop {
        left: side("l"),
        top: side("t"),
        right: side("r"),
        bottom: side("b"),
    }
    .unless_whole()
}

/// Whether an effect of a picture's `a:blip` changes its image ([`changes_image`]). Every
/// effect is read, so that each value not taken is reported.
fn has_color_effects(picture: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    child(picture, names, &names.pic, "blipFill")
        .and_then(|fill| child(fill, names, &names.a, "blip"))
        .is_some_and(|blip| {
            blip.children_through_alternates(names.mc)
                .fold(false, |changes, effect| {
                    changes_image(effect, names, report) | changes
                })
        })
}

/// Whether a picture's `pic:spPr` has an effect the layout does not draw
/// ([`is_effect`]).
fn has_effects(picture: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    child(picture, names, &names.pic, "spPr")
        .is_some_and(|properties| shape_effects(properties, names, report))
}

/// Whether the properties of a shape (`pic:spPr`, `wps:spPr`) have an effect the layout
/// does not draw ([`is_effect`]). Every part is read, so that each value not taken is
/// reported.
pub(super) fn shape_effects(properties: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    properties
        .children_through_alternates(names.mc)
        .fold(false, |effects, part| {
            is_effect(part, names, report) | effects
        })
}

/// Whether a part of a shape's properties (`pic:spPr`, `wps:spPr`) is a shadow, a
/// reflection, a glow, soft edges or a 3-D effect: an `a:effectLst` or `a:effectDag`
/// that lists one, an `a:scene3d` that turns the shape, an `a:sp3d` that gives it a
/// bevel, depth or contour.
fn is_effect(part: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    match part.local_in(&names.a) {
        // Word writes an empty a:effectLst for a picture without effects.
        Some("effectLst" | "effectDag") => {
            part.children_through_alternates(names.mc).next().is_some()
        }
        // A camera in front of the picture, not turned, shows it as it is. Office writes
        // one with a rotation of zeros into the effect styles of themes.
        Some("scene3d") => child(part, names, &names.a, "camera").is_some_and(|camera| {
            let turned = child(camera, names, &names.a, "rot").is_some_and(|rotation| {
                ["lat", "lon", "rev"]
                    .into_iter()
                    .fold(false, |turned, name| {
                        value(
                            rotation,
                            names,
                            name,
                            |angle| angle.parse::<i64>().ok(),
                            report,
                        )
                        .is_some_and(|angle| angle != 0)
                            | turned
                    })
            });
            camera.attribute(&[None], "prst") != Some("orthographicFront") || turned
        }),
        Some("sp3d") => {
            let depth = value(part, names, "extrusionH", coordinate, report);
            let contour = value(part, names, "contourW", coordinate, report);
            child(part, names, &names.a, "bevelT").is_some()
                || child(part, names, &names.a, "bevelB").is_some()
                || depth.is_some_and(|length| length.0 != 0.0)
                || contour.is_some_and(|length| length.0 != 0.0)
        }
        _ => false,
    }
}

/// A picture's transform (`a:xfrm` of `pic:spPr`).
fn transform<'a>(picture: Element<'a>, names: &Names) -> Option<Element<'a>> {
    child(
        child(picture, names, &names.pic, "spPr")?,
        names,
        &names.a,
        "xfrm",
    )
}

/// A picture's rotation clockwise, in degrees (`a:xfrm`'s `rot`, 60,000 to a degree).
fn rotation(picture: Element<'_>, names: &Names, report: Report<'_>) -> f64 {
    transform(picture, names)
        .and_then(|xfrm| {
            value(
                xfrm,
                names,
                "rot",
                |value| value.parse::<i32>().ok(),
                report,
            )
        })
        .map_or(0.0, |value| f64::from(value) / 60_000.0)
}

/// Whether a picture is mirrored (`a:xfrm`'s `flipH` or `flipV`).
fn flip(picture: Element<'_>, names: &Names, name: &str, report: Report<'_>) -> bool {
    transform(picture, names)
        .and_then(|xfrm| value(xfrm, names, name, boolean, report))
        .unwrap_or(false)
}

/// A length of DrawingML (ST_Coordinate and the like), in points: a count of EMUs, or in
/// Strict a number with a unit (ST_UniversalMeasure: `mm`, `cm`, `in`, `pt`, `pc`,
/// `pi`). None for one beyond ST_Coordinate's range, such as a number of hundreds of
/// digits, which `f64` reads as infinity.
///
/// Attribute values are not trimmed: Office takes atomic values only with their
/// whitespace already normalized (MS-OI29500 2.1.1(a), #243). So for [`percentage`] and
/// [`boolean`].
pub(super) fn coordinate(value: &str) -> Option<Pt> {
    let emus = match value.parse::<i64>() {
        Ok(emus) => emus as f64,
        Err(_) => {
            let at = value.len().checked_sub(2)?;
            let (number, unit) = (value.get(..at)?, value.get(at..)?);
            let per_unit = match unit {
                "mm" => 72.0 / 25.4,
                "cm" => 72.0 / 2.54,
                "in" => 72.0,
                "pt" => 1.0,
                "pc" | "pi" => 12.0,
                _ => return None,
            };
            measure_number(number)? * per_unit * EMU_PER_POINT
        }
    };
    // Infinity and NaN are not in the range either.
    COORDINATES
        .contains(&emus)
        .then_some(Pt(emus / EMU_PER_POINT))
}

/// The number of ST_UniversalMeasure and ST_Percentage: `-?[0-9]+(\.[0-9]+)?`.
fn measure_number(value: &str) -> Option<f64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let valid = match digits.split_once('.') {
        Some((whole, fraction)) => all_digits(whole) && all_digits(fraction),
        None => all_digits(digits),
    };
    valid
        .then(|| value.parse().ok())
        .flatten()
        .filter(|number: &f64| number.is_finite())
}

/// A share of DrawingML (ST_Percentage): thousandths of a percent, or in Strict a number
/// of percent with `%`; 0.5 for a half.
pub(super) fn percentage(value: &str) -> Option<f64> {
    if let Some(percent) = value.strip_suffix('%') {
        return measure_number(percent).map(|percent| percent / 100.0);
    }
    value
        .parse::<i32>()
        .ok()
        .map(|value| f64::from(value) / 100_000.0)
}

/// Whether an effect of `a:blip` changes the image: not its `a:extLst`, and not an
/// effect whose values change nothing: `a:lum` without brightness or contrast,
/// `a:alphaModFix` at 100 % and `a:hsl` without a change of hue, saturation or
/// luminance, as Word writes some of them (fdo43573-2-min.docx of LibreOffice's tests
/// has `<a:lum/>`).
fn changes_image(effect: Element<'_>, names: &Names, report: Report<'_>) -> bool {
    let mut differs = |name, none| {
        value(effect, names, name, percentage, report).is_some_and(|value| value != none)
    };
    match effect.local_in(&names.a) {
        None | Some("extLst") => false,
        Some("lum") => differs("bright", 0.0) | differs("contrast", 0.0),
        Some("alphaModFix") => differs("amt", 1.0),
        // The hue is an angle, not a share; only whether it is 0 counts here.
        Some("hsl") => differs("hue", 0.0) | differs("sat", 0.0) | differs("lum", 0.0),
        Some(_) => true,
    }
}

/// A boolean attribute of DrawingML (`xsd:boolean`).
pub(super) fn boolean(value: &str) -> Option<bool> {
    match value {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}
