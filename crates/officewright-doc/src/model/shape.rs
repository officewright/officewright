//! Lines and horizontal rules: a straight line of a drawing (`wps:wsp` whose geometry is
//! `line` or `straightConnector1`, [MS-ODRAWXML] 2.3.3) or of VML (`v:line`, ECMA-376 Part
//! 4, §19.1.2.12), and the horizontal rule Word inserts from Borders, Horizontal Line (a
//! VML `v:rect` with `o:hr`, Part 4, §19.2.2.10 to §19.2.2.14). They are read from the kept
//! XML when asked for.

use officewright_core::Pt;

use super::drawing::{
    self, Anchor, AnchorHorizontalAlign, HorizontalReference, Offsets, VerticalReference,
    attribute, boolean, child, value,
};
use super::text_box::{self, ShapeFill, ShapeOutline};
use super::vml;
use super::xml::Element;
use super::{Document, Names};
use crate::docx::properties::Report;

/// The geometries of a drawing's shape that are a straight line: a line, and the straight
/// connector Word draws when a line joins two shapes (ST_ShapeType).
const LINE_GEOMETRIES: [&str; 2] = ["line", "straightConnector1"];

/// A straight line, of a drawing (`wps:wsp` whose `a:prstGeom` is `line` or
/// `straightConnector1`) or of VML (`v:line`). It is drawn across its frame from one
/// corner to the opposite one, in the line of text or floating.
///
/// ```
/// # fn main() -> officewright_doc::Result<()> {
/// use officewright_core::Pt;
/// use officewright_doc::{Block, Document, LineDash, RunContent};
///
/// let document = Document::open("tests/data/lines.docx")?;
/// let mut lines = Vec::new();
/// for section in document.sections() {
///     for block in section.blocks() {
///         let Block::Paragraph(paragraph) = block else {
///             continue;
///         };
///         for item in paragraph.runs().flat_map(|run| run.content()) {
///             let line = match item {
///                 RunContent::Drawing(drawing) => drawing.line(),
///                 RunContent::VmlDrawing(drawing) => drawing.line(),
///                 _ => None,
///             };
///             let Some(line) = line else {
///                 continue;
///             };
///             let outline = line.outline();
///             lines.push((
///                 line.width(),
///                 line.anchor().is_some(),
///                 outline.map(|outline| outline.width()),
///                 outline.map(|outline| outline.dash()),
///             ));
///         }
///     }
/// }
/// // A DrawingML line in the line of text, and a dashed VML line, which Word places from
/// // the line of text it stands in.
/// assert_eq!(
///     lines,
///     [
///         (Some(Pt(432.0)), false, Some(Pt(1.0)), Some(LineDash::Solid)),
///         (Some(Pt(432.0)), true, Some(Pt(1.0)), Some(LineDash::Dash)),
///     ]
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy)]
pub struct LineShape<'a> {
    document: &'a Document,
    shape: Element<'a>,
    /// The `w:drawing` of a drawing's line; none for a VML line.
    drawing: Option<Element<'a>>,
}

impl std::fmt::Debug for LineShape<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineShape")
            .field("width", &self.width())
            .field("height", &self.height())
            .field("rises", &self.rises())
            .field("outline", &self.outline())
            .field("anchor", &self.anchor())
            .finish_non_exhaustive()
    }
}

impl<'a> LineShape<'a> {
    /// The line of a `w:drawing`, if its shape is one.
    pub(crate) fn in_drawing(document: &'a Document, drawing: Element<'a>) -> Option<Self> {
        let shape = drawing_line(drawing, &document.names)?;
        Some(Self {
            document,
            shape,
            drawing: Some(drawing),
        })
    }

    /// The first `v:line` among the shapes of a `w:pict`, not those of its groups.
    pub(crate) fn in_vml(document: &'a Document, pict: Element<'a>) -> Option<Self> {
        let shape = vml_line(pict, &document.names)?;
        Some(Self {
            document,
            shape,
            drawing: None,
        })
    }

    /// The width of its frame: that of a drawing's frame (`wp:extent`'s `cx`), or how far
    /// apart a VML line's `from` and `to` are across. None when a VML line has no `to`.
    pub fn width(self) -> Option<Pt> {
        match self.drawing {
            Some(drawing) => self.drawing_extent(drawing, "cx"),
            None => {
                let (from, to) = self.ends(&mut |_, _, _| {})?;
                Some(Pt((to.0 - from.0).abs()))
            }
        }
    }

    /// The height of its frame, as [`width`](Self::width) says, down.
    pub fn height(self) -> Option<Pt> {
        match self.drawing {
            Some(drawing) => self.drawing_extent(drawing, "cy"),
            None => {
                let (from, to) = self.ends(&mut |_, _, _| {})?;
                Some(Pt((to.1 - from.1).abs()))
            }
        }
    }

    fn drawing_extent(self, drawing: Element<'_>, side: &str) -> Option<Pt> {
        let names = &self.document.names;
        drawing::extent(
            drawing::frame(drawing, names)?,
            names,
            side,
            &mut |_, _, _| {},
        )
    }

    /// The two ends of a VML line, in points from its position: `from`, 0,0 when not
    /// written, and `to`.
    fn ends(self, report: Report<'_>) -> Option<((f64, f64), (f64, f64))> {
        vml_ends(self.shape, &self.document.names, report)
    }

    /// Whether it runs from its frame's bottom left corner up to its top right one, rather
    /// than down from the top left to the bottom right: a drawing's line mirrored one way
    /// but not both (`a:xfrm`'s `flipH` and `flipV`), a VML line whose `to` is up and to
    /// the right of its `from`, or down and to the left.
    pub fn rises(self) -> bool {
        match self.drawing {
            Some(_) => {
                let flip =
                    |name| flipped(self.shape, &self.document.names, name, &mut |_, _, _| {});
                flip("flipH") != flip("flipV")
            }
            None => self
                .ends(&mut |_, _, _| {})
                .is_some_and(|(from, to)| (to.0 - from.0) * (to.1 - from.1) < 0.0),
        }
    }

    /// How far it is turned clockwise, in degrees, about the middle of its frame
    /// (`a:xfrm`'s `rot`, or `rotation` in the `style` of a VML line); 0 where not written.
    pub fn rotation(self) -> f64 {
        let names = &self.document.names;
        match self.drawing {
            Some(_) => rotation(self.shape, names, &mut |_, _, _| {}),
            None => vml::shape_style(self.shape)
                .read("rotation", vml::angle, &mut |_, _, _| {})
                .unwrap_or(0.0),
        }
    }

    /// The line drawn: its `a:ln`, each of its values else that of the line of the theme's
    /// format scheme its style names (`a:lnRef`); a VML line's `v:stroke`, or its
    /// `stroked`, `strokecolor` and `strokeweight`, black and 0.75 pt where not written.
    /// None for no line.
    pub fn outline(self) -> Option<ShapeOutline> {
        let names = &self.document.names;
        match self.drawing {
            Some(_) => {
                text_box::drawing_outline(self.shape, names, Some(self.document), &mut |_, _, _| {})
            }
            None => text_box::vml_outline(self.shape, None, names, &mut |_, _, _| {}),
        }
    }

    /// Whether either end has an arrowhead, which the layout does not draw: a type other
    /// than `none` of the drawing's own `a:headEnd` or `a:tailEnd`, or of a VML line's
    /// `v:stroke` `startarrow` or `endarrow`. Those of the theme's line are not read.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn has_arrowheads(self) -> bool {
        has_arrowheads(self.shape, self.drawing.is_some(), &self.document.names)
    }

    /// Whether it is hidden (`visibility:hidden` in a VML line's `style`), which Word does
    /// not show.
    pub fn is_hidden(self) -> bool {
        self.drawing.is_none() && vml::is_hidden(self.shape)
    }

    /// How far effects such as shadows reach beyond a drawing's frame on each side
    /// (`wp:effectExtent`); 0 on each side not written, and for a VML line.
    pub fn effect_extent(self) -> Offsets {
        match self.drawing {
            Some(drawing) => {
                let names = &self.document.names;
                drawing::frame(drawing, names).map_or_else(Offsets::default, |frame| {
                    drawing::effect_extent(frame, names, &mut |_, _, _| {})
                })
            }
            None => Offsets::default(),
        }
    }

    /// Where it is when it floats, and how text wraps around it; none for a drawing's line
    /// in the line of text (`wp:inline`).
    ///
    /// A VML line placed `position:absolute` is where its `style` puts it, as a VML
    /// picture is ([`VmlPicture::anchor`](super::VmlPicture::anchor)), with its frame as
    /// far across and down from there as the nearer of its ends is. One in the line of
    /// text takes no room there: Word places it from the character it follows and the top
    /// of the line it is in, its frame's top left corner there, where Word's re-saved copy
    /// of `word-rules/E-cut-lines-shapes.docx` writes it relative to `char` and `line`,
    /// with its ends moved to 0,0, and its reference draws it so. It floats over the text,
    /// or behind it for a negative `z-index`.
    pub fn anchor(self) -> Option<Anchor> {
        let names = &self.document.names;
        match self.drawing {
            Some(drawing) => {
                let frame =
                    drawing::frame(drawing, names).filter(|frame| frame.is(&names.wp, "anchor"))?;
                Some(drawing::anchor(frame, names, &mut |_, _, _| {}))
            }
            None => vml_line_anchor(self.shape, names, &mut |_, _, _| {}),
        }
    }
}

/// A horizontal rule of VML: a `v:rect` with `o:hr` on, which Word inserts from Borders,
/// Horizontal Line and draws as a bar across its paragraph, by default as wide as the text
/// and shaded as if sunk into the page.
///
/// ```
/// # fn main() -> officewright_doc::Result<()> {
/// use officewright_core::Pt;
/// use officewright_doc::{AnchorHorizontalAlign, Block, Document, RunContent};
///
/// let document = Document::open("tests/data/lines.docx")?;
/// let mut rules = Vec::new();
/// for section in document.sections() {
///     for block in section.blocks() {
///         let Block::Paragraph(paragraph) = block else {
///             continue;
///         };
///         for item in paragraph.runs().flat_map(|run| run.content()) {
///             let RunContent::VmlDrawing(drawing) = item else {
///                 continue;
///             };
///             if let Some(rule) = drawing.horizontal_rule() {
///                 rules.push((rule.width(), rule.height(), rule.share(), rule.align()));
///             }
///         }
///     }
/// }
/// // As wide as the text, and half as wide, centred.
/// assert_eq!(
///     rules,
///     [
///         (None, Some(Pt(1.5)), None, AnchorHorizontalAlign::Center),
///         (Some(Pt(225.65)), Some(Pt(1.5)), Some(0.5), AnchorHorizontalAlign::Center),
///     ]
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy)]
pub struct HorizontalRule<'a> {
    document: &'a Document,
    shape: Element<'a>,
}

impl std::fmt::Debug for HorizontalRule<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HorizontalRule")
            .field("width", &self.width())
            .field("height", &self.height())
            .field("share", &self.share())
            .field("align", &self.align())
            .field("shaded", &self.is_shaded())
            .finish_non_exhaustive()
    }
}

impl<'a> HorizontalRule<'a> {
    /// The first `v:rect` with `o:hr` on among the shapes of a `w:pict`.
    pub(crate) fn in_vml(document: &'a Document, pict: Element<'a>) -> Option<Self> {
        let shape = vml_rule(pict, &document.names)?;
        Some(Self { document, shape })
    }

    /// Its width as written (`width` of its `style`); none for 0 or none written.
    ///
    /// Word draws a rule as wide as its share of the text's width ([`share`](Self::share)),
    /// all of it where no share is written, whatever this width is: that is what its
    /// reference of `word-rules/E-rule-cell-width.docx` shows of standard rules (`o:hrstd`)
    /// without a share. Hypotheses: other rules and those with a share are drawn alike, and
    /// the width counts only beside an `o:hrpct` of 0, which Word writes for a rule given a
    /// width of its own. The width written for another rule can be out of date.
    pub fn width(self) -> Option<Pt> {
        vml::shape_style(self.shape)
            .read("width", vml::size, &mut |_, _, _| {})
            .filter(|width| width.0 > 0.0)
    }

    /// The width it is drawn at whatever the text's is: [`width`](Self::width) where
    /// `o:hrpct` is 0. None for a rule that is a share of the text's width, or all of it.
    #[cfg(feature = "pdf")]
    pub(crate) fn own_width(self) -> Option<Pt> {
        let tenths = tenths(self.shape, &self.document.names, &mut |_, _, _| {});
        self.width().filter(|_| tenths == Some(0.0))
    }

    /// Its height (`height` of its `style`); none when not written.
    pub fn height(self) -> Option<Pt> {
        vml::shape_style(self.shape).read("height", vml::size, &mut |_, _, _| {})
    }

    /// The share of the text's width it spans (`o:hrpct`, in tenths of a percent, 1000
    /// for all of it, which a larger value is taken as); none for 0, where
    /// [`width`](Self::width) counts, and none where it is not written, where it does not:
    /// the two are not told apart here.
    pub fn share(self) -> Option<f64> {
        share(self.shape, &self.document.names, &mut |_, _, _| {})
    }

    /// Where it stands across the text when narrower (`o:hralign`): at the left where not
    /// written.
    pub fn align(self) -> AnchorHorizontalAlign {
        align(self.shape, &self.document.names, &mut |_, _, _| {})
    }

    /// Whether it is shaded as if sunk into the page: unless `o:hrnoshade` is on.
    pub fn is_shaded(self) -> bool {
        !flag(
            self.shape,
            &self.document.names,
            "hrnoshade",
            &mut |_, _, _| {},
        )
    }

    /// What it is filled with: its `v:fill`, or its `filled` and `fillcolor`, white where
    /// not written. None for no fill.
    pub fn fill(self) -> Option<ShapeFill> {
        text_box::vml_fill(self.shape, None, &self.document.names, &mut |_, _, _| {})
    }

    /// Whether it is hidden (`visibility:hidden` in its `style`), which Word does not show.
    pub fn is_hidden(self) -> bool {
        vml::is_hidden(self.shape)
    }
}

/// The line of a `w:drawing`: its `wps:wsp`, when its `a:prstGeom` is a line and it holds
/// no text.
fn drawing_line<'a>(drawing: Element<'a>, names: &Names) -> Option<Element<'a>> {
    let shape = drawing::shape(drawing, names)?;
    let properties = child(shape, names, &[names.wps], "spPr")?;
    let geometry = child(properties, names, &names.a, "prstGeom")?;
    let is_line = geometry
        .attribute(&[None], "prst")
        .is_some_and(|prst| LINE_GEOMETRIES.contains(&prst));
    let has_text = shape
        .children_through_alternates(names.mc)
        .any(|part| part.is(&[names.wps], "txbx") || part.is(&[names.wps], "linkedTxbx"));
    (is_line && !has_text).then_some(shape)
}

/// The first `v:line` of a `w:pict`, among its own shapes.
fn vml_line<'a>(pict: Element<'a>, names: &Names) -> Option<Element<'a>> {
    pict.children_through_alternates(names.mc)
        .find(|child| child.is(&names.v, "line"))
}

/// The first `v:rect` of a `w:pict` with `o:hr` on, among its own shapes.
fn vml_rule<'a>(pict: Element<'a>, names: &Names) -> Option<Element<'a>> {
    pict.children_through_alternates(names.mc)
        .filter(|child| child.is(&names.v, "rect"))
        .find(|rect| flag(*rect, names, "hr", &mut |_, _, _| {}))
}

/// Whether an attribute of the Office namespace of VML (`o:hr`, `o:hrnoshade`) is on; off
/// when not written.
fn flag(shape: Element<'_>, names: &Names, name: &str, report: Report<'_>) -> bool {
    attribute(
        shape,
        names,
        (&names.o, "o:"),
        name,
        vml::true_false,
        report,
    )
    .unwrap_or(false)
}

/// The share of the text's width a rule spans ([`HorizontalRule::share`]).
fn share(shape: Element<'_>, names: &Names, report: Report<'_>) -> Option<f64> {
    tenths(shape, names, report)
        .filter(|tenths| *tenths > 0.0)
        // Word offers no more than all of the text's width.
        .map(|tenths| tenths.min(1000.0) / 1000.0)
}

/// A rule's `o:hrpct` as written, in tenths of a percent of the text's width.
fn tenths(shape: Element<'_>, names: &Names, report: Report<'_>) -> Option<f64> {
    attribute(
        shape,
        names,
        (&names.o, "o:"),
        "hrpct",
        |value| {
            value
                .parse::<f64>()
                .ok()
                .filter(|share| share.is_finite() && *share >= 0.0)
        },
        report,
    )
}

/// Where a rule stands across the text ([`HorizontalRule::align`]).
fn align(shape: Element<'_>, names: &Names, report: Report<'_>) -> AnchorHorizontalAlign {
    attribute(
        shape,
        names,
        (&names.o, "o:"),
        "hralign",
        |value| match value {
            "left" => Some(AnchorHorizontalAlign::Left),
            "center" => Some(AnchorHorizontalAlign::Center),
            "right" => Some(AnchorHorizontalAlign::Right),
            _ => None,
        },
        report,
    )
    .unwrap_or(AnchorHorizontalAlign::Left)
}

/// A point of VML (ST_Vector2D): two lengths separated by a comma, as `from` and `to`
/// write them.
fn point(value: &str) -> Option<(f64, f64)> {
    let (x, y) = value.split_once(',')?;
    Some((vml::length(x.trim())?.0, vml::length(y.trim())?.0))
}

/// The ends of a VML line ([`LineShape::ends`]).
fn vml_ends(
    shape: Element<'_>,
    names: &Names,
    report: Report<'_>,
) -> Option<((f64, f64), (f64, f64))> {
    let from = value(shape, names, "from", point, report).unwrap_or((0.0, 0.0));
    let to = value(shape, names, "to", point, report)?;
    Some((from, to))
}

/// Where a VML line is ([`LineShape::anchor`]).
fn vml_line_anchor(shape: Element<'_>, names: &Names, report: Report<'_>) -> Option<Anchor> {
    let (from, to) = vml_ends(shape, names, report)?;
    let (left, top) = (from.0.min(to.0), from.1.min(to.1));
    match vml::anchor(shape, names, report) {
        Some(mut anchor) => {
            // An aligned line is placed by its frame, without its offset.
            anchor.horizontal_offset = anchor.horizontal_offset.map(|offset| Pt(offset.0 + left));
            anchor.vertical_offset = anchor.vertical_offset.map(|offset| Pt(offset.0 + top));
            Some(anchor)
        }
        None => {
            let z_index = vml::shape_style(shape)
                .read("z-index", |value| value.parse::<i32>().ok(), report)
                .unwrap_or(0);
            Some(Anchor {
                horizontal_reference: Some(HorizontalReference::Character),
                horizontal_align: None,
                horizontal_offset: Some(Pt(0.0)),
                vertical_reference: Some(VerticalReference::Line),
                vertical_align: None,
                vertical_offset: Some(Pt(0.0)),
                wrap: None,
                wrap_side: None,
                behind_text: z_index < 0,
                layout_in_cell: true,
                allow_overlap: true,
                z_order: vml::z_order(z_index),
                distances: Offsets::default(),
            })
        }
    }
}

/// The transform of a drawing's shape (`a:xfrm` of `wps:spPr`).
fn transform<'a>(shape: Element<'a>, names: &Names) -> Option<Element<'a>> {
    child(
        child(shape, names, &[names.wps], "spPr")?,
        names,
        &names.a,
        "xfrm",
    )
}

/// Whether a drawing's shape is mirrored (`a:xfrm`'s `flipH` or `flipV`).
fn flipped(shape: Element<'_>, names: &Names, name: &str, report: Report<'_>) -> bool {
    transform(shape, names)
        .and_then(|xfrm| value(xfrm, names, name, boolean, report))
        .unwrap_or(false)
}

/// A drawing's shape's rotation clockwise, in degrees (`a:xfrm`'s `rot`, 60,000 to a
/// degree).
fn rotation(shape: Element<'_>, names: &Names, report: Report<'_>) -> f64 {
    transform(shape, names)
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

/// Whether a line has an arrowhead ([`LineShape::has_arrowheads`]).
fn has_arrowheads(shape: Element<'_>, drawn: bool, names: &Names) -> bool {
    if drawn {
        let Some(line) = child(shape, names, &[names.wps], "spPr")
            .and_then(|properties| child(properties, names, &names.a, "ln"))
        else {
            return false;
        };
        ["headEnd", "tailEnd"].into_iter().any(|end| {
            child(line, names, &names.a, end)
                .and_then(|end| end.attribute(&[None], "type"))
                .is_some_and(|kind| kind != "none")
        })
    } else {
        shape
            .children_through_alternates(names.mc)
            .filter(|child| child.is(&names.v, "stroke"))
            .any(|stroke| {
                ["startarrow", "endarrow"].into_iter().any(|end| {
                    stroke
                        .attribute(&[None], end)
                        .is_some_and(|kind| kind != "none")
                })
            })
    }
}

/// Reports the values of the line or horizontal rule of a drawing (`w:drawing`) or a VML
/// drawing (`w:pict`) that the readers do not take, as the document opens; the readers read
/// them again when asked for, as not written. A drawing's frame is read with the drawing
/// (`drawing::check`).
pub(crate) fn check(holder: Element<'_>, names: &Names, report: Report<'_>) {
    if let Some(shape) = drawing_line(holder, names) {
        flipped(shape, names, "flipH", report);
        flipped(shape, names, "flipV", report);
        rotation(shape, names, report);
        text_box::drawing_outline(shape, names, None, report);
    }
    if let Some(shape) = vml_line(holder, names) {
        vml_ends(shape, names, report);
        let style = vml::shape_style(shape);
        // Its place, whether it floats or stands in the line, and whatever its ends.
        if vml::anchor(shape, names, report).is_none() {
            style.read("z-index", |value| value.parse::<i32>().ok(), report);
        }
        style.read("rotation", vml::angle, report);
        text_box::vml_outline(shape, None, names, report);
    }
    if let Some(shape) = vml_rule(holder, names) {
        let style = vml::shape_style(shape);
        style.read("width", vml::size, report);
        style.read("height", vml::size, report);
        share(shape, names, report);
        align(shape, names, report);
        flag(shape, names, "hrnoshade", report);
        text_box::vml_fill(shape, None, names, report);
    }
}
