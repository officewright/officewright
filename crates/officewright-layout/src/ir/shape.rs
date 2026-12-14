//! Shapes drawn with lines and fills: a rectangle along the frame of the object that shows
//! it, or a straight line across that frame.

use officewright_core::{Color, Pt};

use super::macros::{ir_struct, no_rules};
use super::rules;

ir_struct! {
    /// A shape drawn in the frame of the object that shows it ([`InlineObject`] or
    /// [`AnchoredObject`]): its fill, then its bevel, then its line along its geometry.
    ///
    /// ```
    /// use officewright_core::{Color, Pt};
    /// use officewright_layout::ir::{
    ///     Document, Inline, InlineObject, LineDash, ObjectContent, PageSetup, Paragraph,
    ///     RunStyle, Section, Shape, ShapeGeometry, ShapeLine, Size,
    /// };
    ///
    /// let mut document = Document::default();
    /// let style = document.add_run_style(RunStyle::default());
    /// // A dashed cut line, 432 pt long, on the baseline of an empty paragraph.
    /// let line = Shape::new(ShapeGeometry::LineDown).with_line(Some(
    ///     ShapeLine::default().with_width(Pt(1.0)).with_dash(LineDash::Dash),
    /// ));
    /// let object = InlineObject::new(ObjectContent::Shape(line), Size::new(Pt(432.0), Pt(0.0)));
    /// let paragraph = Paragraph::new(style).with_inlines([Inline::Object(object)]);
    /// document.add_section(Section::new(PageSetup::default()).with_blocks([paragraph.into()]));
    /// document.validate()?;
    /// # Ok::<(), officewright_layout::Error>(())
    /// ```
    ///
    /// [`InlineObject`]: super::InlineObject
    /// [`AnchoredObject`]: super::AnchoredObject
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Shape {
        /// What it is drawn along.
        copy geometry: ShapeGeometry = ShapeGeometry::Rectangle => with_geometry;
        /// The colour a rectangle is filled with; `None` for none. A line has no fill.
        copy fill: Option<Color> = None => with_fill;
        /// Edges drawn inside a rectangle's frame, over its fill; `None` for none.
        copy bevel: Option<Bevel> = None => with_bevel;
        /// The line drawn along the geometry, centred on it; `None` for none.
        copy line: Option<ShapeLine> = None => with_line;
    }
}

impl Shape {
    /// A shape of this geometry, neither filled nor lined.
    pub fn new(geometry: ShapeGeometry) -> Self {
        Self {
            geometry,
            ..Self::default()
        }
    }
}

/// What a shape is drawn along, in the frame of the object that shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShapeGeometry {
    /// The frame.
    #[default]
    Rectangle,
    /// A straight line from the frame's top left corner to its bottom right corner: along
    /// its top when the frame has no height, down its left side when it has no width.
    LineDown,
    /// A straight line from the frame's bottom left corner to its top right corner.
    LineUp,
}

ir_struct! {
    /// The line drawn along a shape's geometry: centred on it, with flat ends, as Word draws
    /// the lines of `word-rules/E-cut-lines-shapes.docx`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ShapeLine {
        /// Its width; 0 for the thinnest line the device draws.
        copy width: Pt = Pt(0.75) => with_width, check rules::non_negative;
        /// Its colour.
        copy color: Color = Color::BLACK => with_color;
        /// Its dashes.
        copy dash: LineDash = LineDash::Solid => with_dash;
    }
}

/// The dashes of a shape's line, as DrawingML presets name them (ST_PresetLineDashVal,
/// ECMA-376 Part 1, §20.1.10.48), which VML's `dashstyle` names too. Each is a pattern of
/// dashes and gaps in widths of the line, which starts at the line's start with a dash:
/// Word's reference of `word-rules/E-cut-lines-shapes.docx` draws `Dash` as 4 widths on
/// and 3 off, for DrawingML and VML alike.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LineDash {
    /// No dashes.
    #[default]
    Solid,
    /// `dot`: 1 on, 3 off.
    Dot,
    /// `dash`: 4 on, 3 off.
    Dash,
    /// `lgDash`: 8 on, 3 off.
    LongDash,
    /// `dashDot`: 4 on, 3 off, 1 on, 3 off.
    DashDot,
    /// `lgDashDot`: 8 on, 3 off, 1 on, 3 off.
    LongDashDot,
    /// `lgDashDotDot`: 8 on, 3 off, then twice 1 on, 3 off.
    LongDashDotDot,
    /// `sysDash`: 3 on, 1 off.
    SystemDash,
    /// `sysDot`: 1 on, 1 off.
    SystemDot,
    /// `sysDashDot`: 3 on, 1 off, 1 on, 1 off.
    SystemDashDot,
    /// `sysDashDotDot`: 3 on, 1 off, then twice 1 on, 1 off.
    SystemDashDotDot,
}

impl LineDash {
    /// The lengths of its dashes and gaps in turn, in widths of the line; empty for a
    /// solid line.
    pub fn pattern(self) -> &'static [f64] {
        match self {
            Self::Solid => &[],
            Self::Dot => &[1.0, 3.0],
            Self::Dash => &[4.0, 3.0],
            Self::LongDash => &[8.0, 3.0],
            Self::DashDot => &[4.0, 3.0, 1.0, 3.0],
            Self::LongDashDot => &[8.0, 3.0, 1.0, 3.0],
            Self::LongDashDotDot => &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
            Self::SystemDash => &[3.0, 1.0],
            Self::SystemDot => &[1.0, 1.0],
            Self::SystemDashDot => &[3.0, 1.0, 1.0, 1.0],
            Self::SystemDashDotDot => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        }
    }
}

ir_struct! {
    /// Edges drawn inside the frame of a rectangle, so that it looks lit from one side: a
    /// band of `width` along each side, the top and left ones in one colour and the bottom
    /// and right ones in another. The top and bottom bands run the frame's whole width and
    /// the side bands between them, as Word draws the edges of a horizontal rule. Bands
    /// wider than half the frame stop at its middle.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Bevel {
        /// The width of each band.
        copy width: Pt = Pt(0.0) => with_width, check rules::non_negative;
        /// The colour of the top and left bands.
        copy top_left: Color = Color::BLACK => with_top_left;
        /// The colour of the bottom and right bands.
        copy bottom_right: Color = Color::WHITE => with_bottom_right;
    }
}

no_rules!(ShapeGeometry, LineDash);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::ir::{
        Document, Inline, InlineObject, ObjectContent, PageSetup, Paragraph, RunStyle, Section,
        Size,
    };

    /// A document whose only paragraph holds an object showing `shape`.
    fn holding(shape: Shape) -> Document {
        let mut document = Document::default();
        let style = document.add_run_style(RunStyle::default());
        let object = InlineObject::new(ObjectContent::Shape(shape), Size::new(Pt(10.0), Pt(0.0)));
        let paragraph = Paragraph::new(style).with_inlines([Inline::Object(object)]);
        document.add_section(Section::new(PageSetup::default()).with_blocks([paragraph.into()]));
        document
    }

    fn invalid(document: &Document) -> String {
        match document.validate() {
            Err(err @ Error::InvalidDocument { .. }) => err.to_string(),
            other => panic!("not an invalid document: {other:?}"),
        }
    }

    #[test]
    fn refuses_a_negative_width_of_a_shape_s_line_or_bevel() {
        let line = ShapeLine::default().with_width(Pt(-1.0));
        let message = invalid(&holding(
            Shape::new(ShapeGeometry::LineDown).with_line(Some(line)),
        ));
        assert!(message.contains("line.width"), "{message}");
        let bevel = Bevel::default().with_width(Pt(-0.5));
        let message = invalid(&holding(Shape::default().with_bevel(Some(bevel))));
        assert!(message.contains("bevel.width"), "{message}");
        let message = invalid(&holding(
            Shape::default().with_bevel(Some(Bevel::default().with_width(Pt(f64::NAN)))),
        ));
        assert!(message.contains("bevel.width"), "{message}");
        assert!(holding(Shape::default()).validate().is_ok());
    }

    /// The presets' lengths, as ECMA-376 Part 1, §20.1.10.48 gives them.
    #[test]
    fn dashes_are_the_presets_lengths() {
        let patterns: Vec<(LineDash, &[f64])> = vec![
            (LineDash::Solid, &[]),
            (LineDash::Dot, &[1.0, 3.0]),
            (LineDash::Dash, &[4.0, 3.0]),
            (LineDash::LongDash, &[8.0, 3.0]),
            (LineDash::DashDot, &[4.0, 3.0, 1.0, 3.0]),
            (LineDash::LongDashDot, &[8.0, 3.0, 1.0, 3.0]),
            (LineDash::LongDashDotDot, &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0]),
            (LineDash::SystemDash, &[3.0, 1.0]),
            (LineDash::SystemDot, &[1.0, 1.0]),
            (LineDash::SystemDashDot, &[3.0, 1.0, 1.0, 1.0]),
            (LineDash::SystemDashDotDot, &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0]),
        ];
        for (dash, pattern) in patterns {
            assert_eq!(dash.pattern(), pattern, "{dash:?}");
        }
    }
}
