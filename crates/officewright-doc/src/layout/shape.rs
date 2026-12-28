//! Lines and horizontal rules as IR shapes: a line, DrawingML or VML, across its frame in
//! the line of text or floating, and a VML horizontal rule as a bar in its line, as Word
//! draws them in its reference of `word-rules/E-cut-lines-shapes.docx`.

use officewright_core::{Color, Pt};
use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::drawing::{anchored, insets};
use super::{Once, Translator};
use crate::model::{
    AnchorHorizontalAlign, CompatibilityMode, CompoundLine, FillKind, HorizontalRule, LineDash,
    LineShape, ShapeOutline, VmlDrawing, WrapKind,
};

/// The width of the bands along the edges of a shaded horizontal rule, inside its frame.
const RULE_BEVEL: Pt = Pt(0.24);
/// The colour of the top and left bands of a shaded horizontal rule.
const RULE_SHADOW: Color = Color::rgb(0xA0, 0xA0, 0xA0);
/// The colour of the bottom and right bands of a shaded horizontal rule.
const RULE_LIGHT: Color = Color::rgb(0xE3, 0xE3, 0xE3);

/// How far below the baseline the bottom of a horizontal rule's frame stands. Word's
/// reference of `word-rules/E-cut-lines-shapes.docx` draws its rules of 1.5 pt, in lines of
/// Calibri 11 pt, 0.47 and 0.48 pt below the baseline, filled in #A0A0A0 (the fill
/// colour) with the bottom and right bands of `RULE_BEVEL` in #E3E3E3 and the top and left
/// ones in #A0A0A0: Windows' colours of the shadow and light of 3-D edges, which the
/// rules' own grey matches. That the place and the bands stay so for other fonts,
/// heights and fill colours is a hypothesis.
const RULE_BELOW_BASELINE: Pt = Pt(0.48);

impl<'a> Translator<'a> {
    /// A line as an IR shape in the line of text or anchored there; none when it is
    /// hidden, which Word does not show, or has no size, which is listed. A line that draws
    /// nothing still floats, so that text wraps around it as Word wraps it.
    pub(super) fn line(&mut self, line: LineShape<'a>) -> Option<ir::Inline> {
        if line.is_hidden() {
            return None;
        }
        let anchor = line.anchor();
        let (Some(width), Some(height)) = (line.width(), line.height()) else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a line without a size is left out".into()
            });
            if anchor.is_some_and(|anchor| anchor.wrap().is_some_and(WrapKind::wraps)) {
                self.report_once(Once::WrapLeftOut, super::drawing::WRAP_LEFT_OUT);
            }
            return None;
        };
        if !self.reported(Once::LineTurned) && line.rotation().rem_euclid(360.0) != 0.0 {
            self.report_once(
                Once::LineTurned,
                "a turned line (a:xfrm rot, or rotation in VML) is drawn unturned, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::LineArrowheads) && line.has_arrowheads() {
            self.report_once(
                Once::LineArrowheads,
                "a line's arrowheads (a:headEnd and a:tailEnd, or startarrow and endarrow in VML) are not drawn, here and wherever else the document has them",
            );
        }
        let geometry = if line.rises() {
            ir::ShapeGeometry::LineUp
        } else {
            ir::ShapeGeometry::LineDown
        };
        let stroke = line.outline().and_then(|outline| self.shape_line(outline));
        let content = ir::ObjectContent::Shape(ir::Shape::new(geometry).with_line(stroke));
        let size = ir::Size::new(width, height);
        let effect_extent = insets(line.effect_extent());
        Some(match anchor {
            Some(anchor) => ir::Inline::anchored(
                // A line's wrap polygon is not read: wrapped tight or through, the text goes
                // around its frame, which the layout reports.
                anchored(content, size, &anchor, None).with_effect_extent(effect_extent),
            ),
            None => ir::InlineObject::new(content, size)
                .with_effect_extent(effect_extent)
                .into(),
        })
    }

    /// A line's outline as the IR's line of a shape. One partly transparent is drawn
    /// opaque, one of no colour the IR holds (a gradient, a pattern, a colour the document
    /// does not define) black, one of several strokes as one, and dashes of the document's
    /// own lengths as plain dashes; each is listed. None for a line that draws nothing.
    fn shape_line(&mut self, outline: ShapeOutline) -> Option<ir::ShapeLine> {
        if outline.opacity() <= 0.0 {
            return None;
        }
        if outline.opacity() < 1.0 {
            self.report_once(
                Once::LineTransparency,
                "a line's partly transparent colour (a:alpha, or opacity in VML) is drawn opaque, here and wherever else the document has one",
            );
        }
        let color = match outline.color() {
            Some((red, green, blue)) => Color::rgb(red, green, blue),
            None => {
                self.report_once(
                    Once::LineColor,
                    "a line in a gradient, a pattern or a colour the document does not define is drawn black, here and wherever else the document has one",
                );
                Color::BLACK
            }
        };
        if outline.compound() != CompoundLine::Single {
            self.report_once(
                Once::LineCompound,
                "a line of two or three strokes (cmpd, or linestyle in VML) is drawn as one, here and wherever else the document has one",
            );
        }
        let dash = match outline.dash() {
            LineDash::Dot => ir::LineDash::Dot,
            LineDash::Dash => ir::LineDash::Dash,
            LineDash::LongDash => ir::LineDash::LongDash,
            LineDash::DashDot => ir::LineDash::DashDot,
            LineDash::LongDashDot => ir::LineDash::LongDashDot,
            LineDash::LongDashDotDot => ir::LineDash::LongDashDotDot,
            LineDash::SystemDash => ir::LineDash::SystemDash,
            LineDash::SystemDot => ir::LineDash::SystemDot,
            LineDash::SystemDashDot => ir::LineDash::SystemDashDot,
            LineDash::SystemDashDotDot => ir::LineDash::SystemDashDotDot,
            LineDash::Custom => {
                self.report_once(
                    Once::LineDash,
                    "a line of dashes of the document's own lengths (a:custDash, or numbers in dashstyle) is drawn with plain dashes, here and wherever else the document has one",
                );
                ir::LineDash::Dash
            }
            _ => ir::LineDash::Solid,
        };
        Some(
            ir::ShapeLine::default()
                .with_width(outline.width())
                .with_color(color)
                .with_dash(dash),
        )
    }

    /// The first line of a VML drawing's own shapes, else its first horizontal rule, as
    /// [`line`](Self::line) and [`horizontal_rule`](Self::horizontal_rule) make them, its
    /// other shapes listed; none when it has neither.
    pub(super) fn vml_line_or_rule(
        &mut self,
        drawing: VmlDrawing<'a>,
    ) -> Option<Option<ir::Inline>> {
        let line = drawing.line();
        let rule = line.is_none().then(|| drawing.horizontal_rule()).flatten();
        if line.is_none() && rule.is_none() {
            return None;
        }
        if drawing.has_other_shapes() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a VML drawing's shapes other than its first line or horizontal rule are left out (w:pict)".into()
            });
            let drawn = line.is_some_and(|line| {
                !line.is_hidden()
                    && line
                        .anchor()
                        .is_some_and(|anchor| anchor.wrap().is_some_and(WrapKind::wraps))
            });
            if drawing.wrapping_shapes() > usize::from(drawn) {
                self.report_once(Once::WrapLeftOut, super::drawing::WRAP_LEFT_OUT);
            }
        }
        Some(match (line, rule) {
            (Some(line), _) => self.line(line),
            (None, Some(rule)) => self.horizontal_rule(rule),
            (None, None) => None,
        })
    }

    /// A horizontal rule as an IR shape in the line of text. None when it is hidden, which
    /// Word does not show, or has no height, which is listed.
    ///
    /// Word's reference of `word-rules/E-rule-cell-width.docx`, in compatibility mode 15, shows
    /// how wide it is and where it stands:
    ///
    /// - It is as wide as the text of its section, or as one column of it, less the indents
    ///   of its paragraph (case 75), or its share of that (`o:hrpct`), in a table cell, a
    ///   nested table, a table in a text box (case 76) and a header as in the body. The
    ///   width in its `style` changes nothing where no share is written (cases 04, 05, 73
    ///   and 74).
    /// - It is aligned in the room of its paragraph, in the cell or the box, and sticks out
    ///   of it where it is wider: past the end aligned left, past the start aligned right,
    ///   on both sides alike centred, and past the page's edge too. In its line it takes
    ///   that room, whatever its width, so that a table keeps its columns. Beside borders
    ///   that reach further into the cell than its margins, and in columns narrower than the
    ///   grid says, that is the room they leave the text, which the layout works out
    ///   ([`ir::LineRoom`]): a hypothesis until a Word render.
    ///
    /// Before mode 15 it is as wide as the room of its paragraph, in the cell or the box, or
    /// its share of that. No reference shows those modes: LibreOffice's
    /// `tdf97648_relativeWidth.docx`, which Word wrote without a mode, has 76.9 pt for a rule
    /// of 75 % in a cell of 2267 twips, 75 % of the cell's text.
    ///
    /// Hypotheses until a Word render: with an `o:hrpct` of 0 the width in the `style`
    /// counts, as Word writes a rule given a width of its own, or all of the text's where
    /// none is written; beside a share it changes nothing; and a rule that is not a standard
    /// one (`o:hrstd`), as all in that document are, is as wide as one that is
    /// (`word-rules/E-rule-attributes.docx` asks all three). A share is one of the width
    /// between the indents; and a rule in a note or in a paragraph of a text box is as wide
    /// as one in the body.
    ///
    /// Not as Word has it: a table fitted to its content keeps the column of a rule as wide
    /// as its grid says, where Word fits it to the column's text alone (case 77, #1020), and in a
    /// section of several columns a rule in the header is as wide as the first, and one in
    /// a later column stands across the first one's width (`word-rules/E-columns-shape.docx`,
    /// case 07, #937).
    pub(super) fn horizontal_rule(&mut self, rule: HorizontalRule<'a>) -> Option<ir::Inline> {
        if rule.is_hidden() {
            return None;
        }
        let Some(height) = rule.height() else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a horizontal rule without a height is left out".into()
            });
            return None;
        };
        let between_indents = |width: Pt| (width.0 - self.paragraph_indents.0).max(0.0);
        let room = between_indents(self.text_width);
        let mode = self.document.settings().effective_compatibility_mode();
        let whole = if mode >= CompatibilityMode::WORD_2013 {
            between_indents(self.section_width)
        } else {
            room
        };
        let width = rule
            .own_width()
            .map_or_else(|| whole * rule.share().unwrap_or(1.0), |width| width.0);
        // What the rule leaves of the room, negative where it sticks out.
        let free = room - width;
        let (left, alignment) = match rule.align() {
            AnchorHorizontalAlign::Center => (free / 2.0, ir::AnchorHorizontalAlign::Center),
            AnchorHorizontalAlign::Right => (free, ir::AnchorHorizontalAlign::Right),
            _ => (0.0, ir::AnchorHorizontalAlign::Left),
        };
        let fill = rule.fill().and_then(|fill| {
            if fill.opacity() < 1.0 || fill.kind() != FillKind::Solid {
                self.report_once(
                    Once::RuleFill,
                    "a horizontal rule's partly transparent, gradient, pattern or picture fill is drawn in one opaque colour, or not at all, here and wherever else the document has one",
                );
            }
            let (red, green, blue) = fill.color()?;
            (fill.opacity() > 0.0).then(|| Color::rgb(red, green, blue))
        });
        let bevel = rule.is_shaded().then(|| {
            ir::Bevel::default()
                .with_width(RULE_BEVEL)
                .with_top_left(RULE_SHADOW)
                .with_bottom_right(RULE_LIGHT)
        });
        let shape = ir::Shape::new(ir::ShapeGeometry::Rectangle)
            .with_fill(fill)
            .with_bevel(bevel);
        let effect_extent = ir::Insets::default()
            .with_left(Pt(left))
            .with_right(Pt(free - left))
            .with_bottom(Pt(-RULE_BELOW_BASELINE.0));
        let follows = if rule.own_width().is_some() {
            ir::LineRoomWidth::Own
        } else if mode >= CompatibilityMode::WORD_2013 {
            ir::LineRoomWidth::Section
        } else {
            ir::LineRoomWidth::Room
        };
        let line_room = ir::LineRoom::default()
            .with_alignment(alignment)
            .with_width(follows);
        Some(
            ir::InlineObject::new(
                ir::ObjectContent::Shape(shape),
                ir::Size::new(Pt(width), height),
            )
            .with_effect_extent(effect_extent)
            .with_line_room(Some(line_room))
            .into(),
        )
    }
}
