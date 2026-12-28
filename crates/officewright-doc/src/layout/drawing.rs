//! Drawings, DrawingML (`w:drawing`) and VML (`w:pict`), and the previews of embedded
//! objects (`w:object`) as IR objects: a picture or a text box in the line or floating,
//! with a picture's image added to the IR once however many pictures show it, or a line or
//! horizontal rule (`shape`). Drawings that show none of these (other shapes, charts,
//! groups) and objects without a preview are listed, but drawings marked hidden that Word
//! does not show: floating ones, and shapes in the line, which keep their room.

use officewright_core::{Color, Pt};
use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::inline::Place;
use super::{Once, Step, Translator};
use crate::model::{
    Anchor, AnchorHorizontalAlign, AnchorVerticalAlign, CompoundLine, Crop, Drawing,
    EmbeddedObject, FillKind, HorizontalReference, Image, LineAlignment, LineDash, Offsets,
    ShapeFill, ShapeOutline, TextBox, TextBoxAnchor, TextBoxDirection, VerticalReference,
    VmlDrawing, VmlPicture, WrapKind, WrapPolygon, WrapSide,
};

/// What a text box may have that the IR does not hold: what is listed once for it,
/// whether a box has it, and the entry.
type Feature<'a> = (Once, fn(TextBox<'a>) -> bool, &'static str);

/// The entry for floating drawings left out that Word moves the text around: the layout
/// writes the same words for those it draws, which the text does not move around either.
pub(super) const WRAP_LEFT_OUT: &str = "text does not wrap around floating objects yet: where a shape or drawing that is left out floats with text wrapping around it, the text stands as if it were not there, here and wherever else the document has one";

/// Whether a drawing anchored as `anchor` floats with text wrapping around it.
fn wraps(anchor: Option<Anchor>) -> bool {
    anchor.is_some_and(|anchor| anchor.wrap().is_some_and(WrapKind::wraps))
}

/// The room an inline VML text box takes in its line beyond its frame, below and right:
/// its frame's bottom stands this far above the baseline, and the text after it starts
/// this far past its right edge. Word's reference of `word-rules/E-textbox-vml-inline.docx`
/// (#521) shows 1.48 to 1.50 pt below and 1.60 to 1.64 pt at the right of a 216 by 90 pt
/// box in a line of Calibri 11 pt, where an inline VML picture and an inline DrawingML
/// text box take none. That it is the same for other fonts, sizes and boxes is a
/// hypothesis until Word renders `E-textbox-vml-inline-shapes`.
const VML_INLINE_TEXT_BOX_ROOM: (Pt, Pt) = (Pt(1.5), Pt(1.6));

/// The width and height of the space Office reads a wrapping polygon's points in
/// ([`WrapPolygon`]): a point's coordinates over it are its shares of the frame.
const WRAP_SPACE: f64 = 21_600.0;

/// The PNG file signature.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The start of a JPEG file: a start of image marker and the next marker's 0xFF.
const JPEG: &[u8] = b"\xFF\xD8\xFF";

impl<'a> Translator<'a> {
    /// A drawing as an IR object in the line or anchored there, at `place` among the
    /// inlines of its paragraph, or none when it shows no picture or text box or has no
    /// size; both are listed. A floating drawing marked hidden is none and not listed, and
    /// a hidden shape in the line an unpainted shape of its frame, not listed either. A picture
    /// whose image the package does not have keeps its frame, empty, and is listed.
    pub(super) fn drawing(&mut self, drawing: Drawing<'a>, place: Place) -> Option<ir::Inline> {
        // Word shows no floating drawing marked hidden and moves no text around it
        // (`word-rules/E-hidden-drawings.docx`, cases 06 to 11), so nothing of it is left
        // out of the PDF, and nothing is listed.
        let hidden = drawing.is_hidden();
        if hidden && drawing.anchor().is_some() {
            return None;
        }
        let Some(picture) = drawing.picture() else {
            if let Some(text_box) = drawing.text_box() {
                // In the line, Word draws a hidden text box's text, not its fill and
                // outline (case 03); a hidden picture it draws whole (case 02).
                return self.text_box_object(text_box, drawing.effect_extent(), place, !hidden);
            }
            // In the line, Word draws nothing of a hidden shape without text, but keeps its
            // frame's room (case 04): an unpainted shape of its frame, and nothing is
            // left out. A hidden line too. A hidden chart, SmartArt, group or canvas keeps
            // its entry: Word draws a hidden picture and a hidden text box's text in the
            // line, and no reference shows what it does with these.
            if let (true, true, Some(width), Some(height)) = (
                hidden,
                drawing.is_shape(),
                drawing.width(),
                drawing.height(),
            ) {
                return Some(
                    // An unpainted rectangle, which a text box may hold too (from the
                    // re-check of #738: an empty text box inside a text box is refused).
                    ir::InlineObject::new(
                        ir::ObjectContent::Shape(ir::Shape::new(ir::ShapeGeometry::Rectangle)),
                        ir::Size::new(width, height),
                    )
                    .with_effect_extent(insets(drawing.effect_extent()))
                    .into(),
                );
            }
            if let Some(line) = drawing.line() {
                return self.line(line);
            }
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a drawing that shows no picture (a shape, chart or group) is left out".into()
            });
            self.report_wrap_left_out(drawing.anchor());
            return None;
        };
        let (Some(width), Some(height)) = (drawing.width(), drawing.height()) else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a picture without a size is left out".into()
            });
            self.report_wrap_left_out(drawing.anchor());
            return None;
        };
        let image = self.picture_image(picture.image_index(), picture.image());
        // The IR's picture has no outline, colour effects, other effects or shape yet
        // (#303). Each is looked for until it is listed.
        if !self.reported(Once::PictureOutline) && picture.has_outline() {
            self.report_once(
                Once::PictureOutline,
                "a picture's outline (a:ln) is not drawn, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::PictureColor) && picture.has_color_effects() {
            self.report_once(
                Once::PictureColor,
                "a picture's colour or transparency effects (a:blip, such as a:grayscl or a:lum) are not applied, here and wherever else the document has them",
            );
        }
        if !self.reported(Once::PictureEffects) && picture.has_effects() {
            self.report_once(
                Once::PictureEffects,
                "a picture's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d) is not drawn, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::PictureShape) && picture.is_shaped() {
            self.report_once(
                Once::PictureShape,
                "a picture cut to a shape (a:prstGeom other than rect, or a:custGeom) is drawn whole as a rectangle, here and wherever else the document has one",
            );
        }
        let content = ir::ObjectContent::Picture(
            ir::Picture::new(image)
                .with_crop(picture.crop().map(crop))
                .with_rotation(picture.rotation())
                .with_flip_horizontal(picture.flip_horizontal())
                .with_flip_vertical(picture.flip_vertical()),
        );
        let size = ir::Size::new(width, height);
        let effect_extent = insets(drawing.effect_extent());
        let Some(anchor) = drawing.anchor() else {
            return Some(
                ir::InlineObject::new(content, size)
                    .with_effect_extent(effect_extent)
                    .into(),
            );
        };
        Some(ir::Inline::anchored(
            anchored(content, size, &anchor, drawing.wrap_polygon().as_ref())
                .with_effect_extent(effect_extent),
        ))
    }

    /// Lists, once, that text does not wrap around a floating drawing left out, anchored
    /// as `anchor` says, where Word moves the text around it.
    fn report_wrap_left_out(&mut self, anchor: Option<Anchor>) {
        if wraps(anchor) {
            self.report_once(Once::WrapLeftOut, WRAP_LEFT_OUT);
        }
    }

    /// A VML drawing as an IR object in the line or anchored there, as
    /// [`drawing`](Self::drawing) makes one of a drawing: its picture, else the first of
    /// its own shapes that is a text box. None when it shows neither, has no size, or is
    /// hidden, which Word does not show either.
    pub(super) fn vml_drawing(
        &mut self,
        drawing: VmlDrawing<'a>,
        place: Place,
    ) -> Option<ir::Inline> {
        let Some(picture) = drawing.picture() else {
            return self.vml_text_box(drawing, place);
        };
        if drawing.has_other_shapes() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a VML drawing's shapes other than its first picture are left out (w:pict)".into()
            });
            let drawn = !picture.is_hidden() && wraps(picture.anchor());
            if drawing.wrapping_shapes() > usize::from(drawn) {
                self.report_once(Once::WrapLeftOut, WRAP_LEFT_OUT);
            }
        }
        self.vml_picture(picture)
    }

    /// The first of a VML drawing's own shapes that is a text box, as an IR object; the
    /// drawing's other shapes, and the text boxes of its groups, which a group places, are
    /// listed.
    fn vml_text_box(&mut self, drawing: VmlDrawing<'a>, place: Place) -> Option<ir::Inline> {
        let Some(text_box) = drawing
            .text_boxes()
            .find(|text_box| !text_box.is_in_group())
        else {
            if let Some(shown) = self.vml_line_or_rule(drawing) {
                return shown;
            }
            if drawing.text_boxes().next().is_some() {
                self.leave_out(ReportKind::FeatureUnsupported, || {
                    "a group of VML shapes is left out, with the text boxes in it (w:pict)".into()
                });
            } else {
                self.leave_out(ReportKind::FeatureUnsupported, || {
                    "a VML drawing that shows no picture or text box (a shape or group) is left out (w:pict)"
                        .into()
                });
            }
            if drawing.wrapping_shapes() > 0 {
                self.report_once(Once::WrapLeftOut, WRAP_LEFT_OUT);
            }
            return None;
        };
        if drawing.has_other_shapes() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a VML drawing's shapes other than its first text box are left out (w:pict)".into()
            });
            let drawn = !text_box.is_hidden() && wraps(text_box.anchor());
            if drawing.wrapping_shapes() > usize::from(drawn) {
                self.report_once(Once::WrapLeftOut, WRAP_LEFT_OUT);
            }
        }
        // In the line, Word gives the box room below and right of its frame, and draws it
        // from its paragraph's top, above the space before (#521).
        Some(
            match self.text_box_object(text_box, Offsets::default(), place, true)? {
                ir::Inline::Object(object) => {
                    let (bottom, right) = VML_INLINE_TEXT_BOX_ROOM;
                    object
                        .with_effect_extent(
                            ir::Insets::default().with_bottom(bottom).with_right(right),
                        )
                        .with_raised_by_space_before(true)
                        .into()
                }
                floating => floating,
            },
        )
    }

    /// A text box as an IR object in the line or anchored there, its frame taking
    /// `effect_extent` more room, as [`drawing`](Self::drawing) places a picture; none
    /// when it is hidden, which Word does not show, or has no size, which is listed.
    fn text_box_object(
        &mut self,
        text_box: TextBox<'a>,
        effect_extent: Offsets,
        place: Place,
        painted: bool,
    ) -> Option<ir::Inline> {
        if text_box.is_hidden() {
            return None;
        }
        let (Some(width), Some(height)) = (text_box.width(), text_box.height()) else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a text box without a size is left out".into()
            });
            self.report_wrap_left_out(text_box.anchor());
            return None;
        };
        let content = self.text_box(text_box, place, painted);
        let size = ir::Size::new(width, height);
        let effect_extent = insets(effect_extent);
        Some(match text_box.anchor() {
            Some(anchor) => ir::Inline::anchored(
                anchored(content, size, &anchor, text_box.wrap_polygon().as_ref())
                    .with_effect_extent(effect_extent),
            ),
            None => ir::InlineObject::new(content, size)
                .with_effect_extent(effect_extent)
                .into(),
        })
    }

    /// A text box as IR content, its blocks translated as a story of their own, at
    /// `place` among the inlines of the paragraph that holds it, where what the box has that
    /// the IR does not hold is listed too. The model reads no text box in another (the
    /// document leaves out the content of such a box as it opens), so that no IR text box
    /// holds one, which `Document::validate` refuses.
    #[inline(never)]
    fn text_box(
        &mut self,
        text_box: TextBox<'a>,
        place: Place,
        painted: bool,
    ) -> ir::ObjectContent {
        let depth = self.path.len();
        self.path.push(Step::Index(place.index));
        if let Some(index) = place.in_result {
            self.path
                .extend([Step::Field("result"), Step::Index(index)]);
        }
        self.path.push(Step::Field("content"));
        self.list_text_box_features(text_box);
        let line = text_box.outline();
        let (fill, painted_line) = if painted {
            (text_box.fill(), line)
        } else {
            (None, None)
        };
        let fill = self.text_box_fill(fill);
        let outline = self.text_box_outline(painted_line);
        // Word starts a box's text inside its line: the insets count from the line's inner
        // edge, half a centred line's width and all of a line inside the frame within it, on
        // every side (Word's references of E-textbox-fill-outline, cases 04 to 06, and of
        // E-textbox-vml). The IR's insets count from the frame. A hidden box's line keeps
        // that room though Word draws no line (E-hidden-drawings, case 03).
        let reach = match line.filter(|line| line.opacity() > 0.0) {
            Some(line) => match line.alignment() {
                LineAlignment::Inside => line.width().0,
                _ => line.width().0 / 2.0,
            },
            None => 0.0,
        };
        let written = text_box.insets();
        if !self.reported(Once::TextBoxInsets)
            && [
                written.left(),
                written.top(),
                written.right(),
                written.bottom(),
            ]
            .into_iter()
            .any(|inset| inset.0 < 0.0)
        {
            self.report_once(
                Once::TextBoxInsets,
                "a text box's negative inset (lIns, tIns, rIns, bIns, or inset in VML) is taken as 0, here and wherever else the document has one",
            );
        }
        let not_negative = |inset: Pt| Pt(inset.0.max(0.0) + reach);
        let insets = ir::Insets::default()
            .with_left(not_negative(written.left()))
            .with_top(not_negative(written.top()))
            .with_right(not_negative(written.right()))
            .with_bottom(not_negative(written.bottom()));
        // Word offers only these three for a text box; justified and distributed text is
        // taken as the IR says.
        let anchor = match text_box.vertical_anchor() {
            TextBoxAnchor::Top | TextBoxAnchor::Distributed => ir::TextBoxAnchor::Top,
            TextBoxAnchor::Center | TextBoxAnchor::Justified => ir::TextBoxAnchor::Center,
            TextBoxAnchor::Bottom => ir::TextBoxAnchor::Bottom,
        };
        let in_text_box = std::mem::replace(&mut self.in_text_box, true);
        let inside = text_box.width().unwrap_or_default().0 - insets.left().0 - insets.right().0;
        let outer = std::mem::replace(&mut self.text_width, Pt(inside.max(0.0)));
        let (gaps, apart) = (self.gaps, self.apart);
        let blocks = self.blocks(text_box.blocks());
        let fit = text_box_fit(text_box, self.gaps == gaps, self.apart != apart);
        self.text_width = outer;
        self.in_text_box = in_text_box;
        self.path.truncate(depth);
        ir::ObjectContent::text_box(
            ir::TextBox::new()
                .with_blocks(blocks)
                .with_insets(insets)
                .with_anchor(anchor)
                .with_wraps_text(!runs_past_sides(text_box))
                .with_fit(fit)
                .with_fill(fill)
                .with_outline(outline),
        )
    }

    /// Lists, once per document each, what a text box has that the IR does not hold:
    /// each is looked for until it is listed.
    fn list_text_box_features(&mut self, text_box: TextBox<'a>) {
        let features: [Feature<'a>; 9] = [
            (
                Once::TextBoxLinked,
                TextBox::is_linked,
                "a chain of linked text boxes (wps:linkedTxbx, or mso-next-textbox in VML) is drawn with all its text in its first box, here and wherever else the document has one",
            ),
            (
                Once::TextBoxRotated,
                |text_box| text_box.rotation().rem_euclid(360.0) != 0.0,
                "a turned text box (a:xfrm rot, or rotation in VML) is drawn upright, here and wherever else the document has one",
            ),
            (
                Once::TextBoxVertical,
                |text_box| text_box.text_direction() != TextBoxDirection::Horizontal,
                "vertical text in a text box (wps:bodyPr vert, or layout-flow in VML) is drawn across, here and wherever else the document has some",
            ),
            (
                Once::TextBoxUnwrapped,
                runs_past_sides,
                "the text of a text box that does not wrap it (wps:bodyPr wrap=\"none\", or mso-wrap-style:none in VML) is drawn on one line past the sides of the box, whose frame is as wide as written, here and wherever else the document has one",
            ),
            (
                Once::TextBoxWordArt,
                TextBox::is_word_art,
                "WordArt (fromWordArt, or a:prstTxWarp) is drawn as plain text in a box, here and wherever else the document has some",
            ),
            (
                Once::TextBoxColumns,
                |text_box| text_box.columns() > 1,
                "the columns of a text box (numCol) are drawn as one, here and wherever else the document has them",
            ),
            (
                Once::TextBoxShape,
                TextBox::is_shaped,
                "a text box shaped other than as a rectangle (a:prstGeom other than rect, a:custGeom, or a VML shape such as v:roundrect or a callout) is drawn as a rectangle, here and wherever else the document has one",
            ),
            (
                Once::TextBoxEffects,
                TextBox::has_effects,
                "a text box's shadow, reflection, glow, soft edges or 3-D effect (a:effectLst, a:scene3d, a:sp3d, or v:shadow) is not drawn, here and wherever else the document has one",
            ),
            (
                Once::TextBoxEllipsis,
                TextBox::ends_in_ellipsis,
                "text taller than a text box that ends it in an ellipsis (vertOverflow ellipsis) is cut off at its bottom without one, here and wherever else the document has some",
            ),
        ];
        for (once, has, message) in features {
            if !self.reported(once) && has(text_box) {
                self.report_once(once, message);
            }
        }
    }

    /// The colour a text box is filled with, or none for no fill and for a picture, which
    /// is listed. A gradient or a pattern is filled with its first colour, and a colour
    /// partly transparent as if opaque; both are listed.
    fn text_box_fill(&mut self, fill: Option<ShapeFill>) -> Option<Color> {
        let fill = fill.filter(|fill| fill.opacity() > 0.0)?;
        match fill.kind() {
            FillKind::Solid => {}
            FillKind::Gradient | FillKind::Pattern => self.report_once(
                Once::TextBoxFill,
                "a text box's gradient or pattern fill (a:gradFill, a:pattFill, or a v:fill of that type) is drawn in its first colour, here and wherever else the document has one",
            ),
            // The model gives a picture no colour.
            FillKind::Picture => self.report_once(
                Once::TextBoxPictureFill,
                "a text box's picture fill (a:blipFill, or a v:fill of type tile or frame) is left out, here and wherever else the document has one",
            ),
        }
        if fill.opacity() < 1.0 {
            self.report_transparency();
        }
        let (red, green, blue) = fill.color()?;
        Some(Color::rgb(red, green, blue))
    }

    /// The line around a text box as an IR border. A line partly transparent is drawn as
    /// if opaque, one of no colour the IR holds (a gradient, a pattern, a colour the
    /// document does not define) black, and dashes the IR has no style for (of the
    /// document's own lengths, or on a double line) plainly; each is listed.
    fn text_box_outline(&mut self, outline: Option<ShapeOutline>) -> Option<ir::Border> {
        let outline = outline.filter(|outline| outline.opacity() > 0.0)?;
        if outline.opacity() < 1.0 {
            self.report_transparency();
        }
        let color = match outline.color() {
            Some((red, green, blue)) => ir::ColorValue::Rgb(Color::rgb(red, green, blue)),
            None => {
                self.report_once(
                    Once::TextBoxLineColor,
                    "a text box's line in a gradient, a pattern or a colour the document does not define is drawn black, here and wherever else the document has one",
                );
                ir::ColorValue::Auto
            }
        };
        if outline.alignment() == LineAlignment::Inside {
            self.report_once(
                Once::TextBoxLineInside,
                "a text box's line inside its frame (a:ln algn=\"in\") is drawn centred on the frame, here and wherever else the document has one",
            );
        }
        let dash = outline.dash();
        let style = match outline.compound() {
            CompoundLine::Single => match dash {
                LineDash::Solid => ir::BorderStyle::Single,
                LineDash::Dot | LineDash::SystemDot => ir::BorderStyle::Dotted,
                LineDash::Dash | LineDash::LongDash | LineDash::SystemDash | LineDash::Custom => {
                    ir::BorderStyle::Dashed
                }
                LineDash::DashDot | LineDash::LongDashDot | LineDash::SystemDashDot => {
                    ir::BorderStyle::DotDash
                }
                LineDash::LongDashDotDot | LineDash::SystemDashDotDot => {
                    ir::BorderStyle::DotDotDash
                }
            },
            CompoundLine::Double => ir::BorderStyle::Double,
            CompoundLine::ThickThin => ir::BorderStyle::ThickThinSmallGap,
            CompoundLine::ThinThick => ir::BorderStyle::ThinThickSmallGap,
            CompoundLine::Triple => ir::BorderStyle::ThinThickThinSmallGap,
        };
        let plain = dash == LineDash::Custom
            || (outline.compound() != CompoundLine::Single && dash != LineDash::Solid);
        if plain {
            self.report_once(
                Once::TextBoxDash,
                "a text box's line of dashes of the document's own lengths (a:custDash, or numbers in dashstyle) or of dashes on a double or triple line is drawn with plain dashes or solid, here and wherever else the document has one",
            );
        }
        Some(
            ir::Border::default()
                .with_style(style)
                .with_width(outline.width())
                .with_color(color),
        )
    }

    /// Lists a fill or a line of a text box that is partly transparent.
    fn report_transparency(&mut self) {
        self.report_once(
            Once::TextBoxTransparency,
            "a text box's partly transparent fill or line (a:alpha, or opacity in VML) is drawn opaque, here and wherever else the document has one",
        );
    }

    /// An embedded object as its preview picture, in the line or anchored there, as
    /// [`vml_drawing`](Self::vml_drawing) makes one of a VML drawing's picture; none,
    /// listed, when it has no preview or holds a drawing, which Word shows in its place.
    pub(super) fn embedded_object(&mut self, object: EmbeddedObject<'a>) -> Option<ir::Inline> {
        if object.has_drawing() {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "an embedded object shown by a drawing (w:drawing in w:object) is left out".into()
            });
            if object.drawing_wraps_text() {
                self.report_once(Once::WrapLeftOut, WRAP_LEFT_OUT);
            }
            return None;
        }
        let Some(preview) = object.preview() else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "an embedded object without a preview picture is left out (w:object)".into()
            });
            return None;
        };
        self.vml_picture(preview)
    }

    /// A VML picture as an IR object in the line or anchored there; none when it has no
    /// size, or is hidden, which Word does not show either.
    fn vml_picture(&mut self, picture: VmlPicture<'a>) -> Option<ir::Inline> {
        if picture.is_hidden() {
            return None;
        }
        let (Some(width), Some(height)) = (picture.width(), picture.height()) else {
            self.leave_out(ReportKind::FeatureUnsupported, || {
                "a picture without a size is left out".into()
            });
            self.report_wrap_left_out(picture.anchor());
            return None;
        };
        let image = self.picture_image(picture.image_index(), picture.image());
        // As for DrawingML (#303), each is looked for until it is listed.
        if !self.reported(Once::VmlPictureOutline) && picture.has_outline() {
            self.report_once(
                Once::VmlPictureOutline,
                "a VML picture's outline (stroked, v:stroke) is not drawn, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::VmlPictureColor) && picture.has_color_adjustments() {
            self.report_once(
                Once::VmlPictureColor,
                "a VML picture's colour adjustments (v:imagedata, such as gain, blacklevel or grayscale) are not applied, here and wherever else the document has them",
            );
        }
        if !self.reported(Once::VmlPictureShadow) && picture.has_shadow() {
            self.report_once(
                Once::VmlPictureShadow,
                "a VML picture's shadow (v:shadow) is not drawn, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::VmlPictureBorder) && picture.has_border() {
            self.report_once(
                Once::VmlPictureBorder,
                "a VML picture's border (w10:bordertop and the others) is not drawn, here and wherever else the document has one",
            );
        }
        if !self.reported(Once::VmlPictureText) && picture.has_text() {
            self.report_once(
                Once::VmlPictureText,
                "a VML picture's text (v:textbox) is left out, here and wherever else the document has some",
            );
        }
        // Word turns a VML picture first and mirrors it then, where the IR, as DrawingML, has
        // it mirrored first: mirrored one way, it is turned the other way round
        // (`word-rules/E-picture-turned.docx`, case 13); mirrored both ways, the same way.
        let (across, down) = (picture.flip_horizontal(), picture.flip_vertical());
        let rotation = if across == down {
            picture.rotation()
        } else {
            -picture.rotation()
        };
        let content = ir::ObjectContent::Picture(
            ir::Picture::new(image)
                .with_crop(picture.crop().map(crop))
                .with_rotation(rotation)
                .with_flip_horizontal(across)
                .with_flip_vertical(down),
        );
        let size = ir::Size::new(width, height);
        Some(match picture.anchor() {
            Some(anchor) => ir::Inline::anchored(anchored(
                content,
                size,
                &anchor,
                picture.wrap_polygon().as_ref(),
            )),
            None => ir::InlineObject::new(content, size).into(),
        })
    }

    /// The IR image a picture shows, or the empty one, listed, when the package does not
    /// have its image: the layout keeps the picture's frame.
    fn picture_image(&mut self, index: Option<u32>, image: Option<Image<'a>>) -> ir::ImageId {
        match image {
            Some(image) => self.image(index, image),
            None => {
                self.leave_out(ReportKind::FeatureUnsupported, || {
                    "a picture's image is not in the package: its frame is left empty".into()
                });
                self.missing_image()
            }
        }
    }

    /// The IR image of an image of the package, added the first time a picture shows it.
    fn image(&mut self, index: Option<u32>, image: Image<'a>) -> ir::ImageId {
        if let Some(id) = index.and_then(|index| self.images.get(&index)) {
            return *id;
        }
        let format = format(image.content_type(), image.bytes());
        let id = self
            .ir
            .add_image(ir::ImageData::new(format, image.shared()));
        if let Some(index) = index {
            self.images.insert(index, id);
        }
        id
    }

    /// One empty image for every picture whose image the package does not have, which
    /// the layout shows as a placeholder of the picture's size.
    fn missing_image(&mut self) -> ir::ImageId {
        if let Some(id) = self.missing_image {
            return id;
        }
        let id = self.ir.add_image(ir::ImageData::new(
            ir::ImageFormat::Other("missing".into()),
            Vec::new(),
        ));
        self.missing_image = Some(id);
        id
    }
}

/// The format of an image, by its signature whatever the package calls it, else by the
/// short name of its content type (`emf` for `image/x-emf`, `svg` for `image/svg+xml`): a WMF
/// without the header that places it has no signature.
fn format(content_type: &str, bytes: &[u8]) -> ir::ImageFormat {
    if bytes.starts_with(PNG) {
        return ir::ImageFormat::Png;
    }
    if bytes.starts_with(JPEG) {
        return ir::ImageFormat::Jpeg;
    }
    let name = signature(bytes).map_or_else(|| subtype(content_type), str::to_owned);
    match name.as_str() {
        "emf" => ir::ImageFormat::Emf,
        "wmf" => ir::ImageFormat::Wmf,
        "" => ir::ImageFormat::Other("unknown".into()),
        _ => ir::ImageFormat::Other(name),
    }
}

/// The short name of a format other than PNG and JPEG, by its signature: GIF, BMP,
/// TIFF, EMF ([MS-EMF] 2.3.4.2, the header record with " EMF" at byte 40) and placeable
/// WMF ([MS-WMF] 2.3.2.3).
fn signature(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some("tiff")
    } else if bytes.starts_with(&[1, 0, 0, 0]) && bytes.get(40..44) == Some(b" EMF") {
        Some("emf")
    } else if bytes.starts_with(&[0xD7, 0xCD, 0xC6, 0x9A]) {
        Some("wmf")
    } else {
        None
    }
}

/// The subtype of a content type, without `x-` and `+xml`, in lower case.
fn subtype(content_type: &str) -> String {
    let subtype = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let subtype = subtype.strip_prefix("x-").unwrap_or(&subtype);
    subtype.strip_suffix("+xml").unwrap_or(subtype).to_owned()
}

/// The IR's crop of a picture.
fn crop(crop: Crop) -> ir::Crop {
    ir::Crop::default()
        .with_left(crop.left())
        .with_top(crop.top())
        .with_right(crop.right())
        .with_bottom(crop.bottom())
}

/// A floating object placed by its anchor, with the polygon text wrapped tight or through
/// goes around, if it has one.
pub(super) fn anchored(
    content: ir::ObjectContent,
    size: ir::Size,
    anchor: &Anchor,
    polygon: Option<&WrapPolygon>,
) -> ir::AnchoredObject {
    ir::AnchoredObject::new(content, size, horizontal(anchor), vertical(anchor))
        .with_wrap(wrap(anchor.wrap()))
        .with_wrap_side(wrap_side(anchor.wrap_side()))
        .with_wrap_polygon(
            polygon
                .map_or(&[][..], WrapPolygon::points)
                .iter()
                .map(|&(x, y)| {
                    ir::WrapPoint::default()
                        .with_x(x as f64 / WRAP_SPACE)
                        .with_y(y as f64 / WRAP_SPACE)
                }),
        )
        .with_behind_text(anchor.behind_text())
        .with_layout_in_cell(anchor.layout_in_cell())
        .with_allow_overlap(anchor.allow_overlap())
        .with_z_order(anchor.z_order())
        .with_distances(insets(anchor.distances()))
}

pub(super) fn insets(offsets: Offsets) -> ir::Insets {
    ir::Insets::default()
        .with_left(offsets.left())
        .with_top(offsets.top())
        .with_right(offsets.right())
        .with_bottom(offsets.bottom())
}

/// Where a floating picture is across: by alignment if the file gives one, else by
/// offset; from the column when the file does not say from what.
fn horizontal(anchor: &Anchor) -> ir::HorizontalAnchor {
    let relative_to = match anchor.horizontal_reference() {
        Some(HorizontalReference::Character) => ir::HorizontalReference::Character,
        Some(HorizontalReference::InsideMargin) => ir::HorizontalReference::InsideMargin,
        Some(HorizontalReference::LeftMargin) => ir::HorizontalReference::LeftMargin,
        Some(HorizontalReference::Margin) => ir::HorizontalReference::Margin,
        Some(HorizontalReference::OutsideMargin) => ir::HorizontalReference::OutsideMargin,
        Some(HorizontalReference::Page) => ir::HorizontalReference::Page,
        Some(HorizontalReference::RightMargin) => ir::HorizontalReference::RightMargin,
        Some(HorizontalReference::Column) | None => ir::HorizontalReference::Column,
    };
    let placement = match anchor.horizontal_align() {
        Some(align) => ir::HorizontalPlacement::Align(match align {
            AnchorHorizontalAlign::Left => ir::AnchorHorizontalAlign::Left,
            AnchorHorizontalAlign::Right => ir::AnchorHorizontalAlign::Right,
            AnchorHorizontalAlign::Center => ir::AnchorHorizontalAlign::Center,
            AnchorHorizontalAlign::Inside => ir::AnchorHorizontalAlign::Inside,
            AnchorHorizontalAlign::Outside => ir::AnchorHorizontalAlign::Outside,
        }),
        None => ir::HorizontalPlacement::Offset(anchor.horizontal_offset().unwrap_or(Pt(0.0))),
    };
    ir::HorizontalAnchor::default()
        .with_relative_to(relative_to)
        .with_placement(placement)
}

/// Where a floating picture is down, as [`horizontal`] says; from the paragraph when the
/// file does not say from what.
fn vertical(anchor: &Anchor) -> ir::VerticalAnchor {
    let relative_to = match anchor.vertical_reference() {
        Some(VerticalReference::BottomMargin) => ir::VerticalReference::BottomMargin,
        Some(VerticalReference::InsideMargin) => ir::VerticalReference::InsideMargin,
        Some(VerticalReference::Line) => ir::VerticalReference::Line,
        Some(VerticalReference::Margin) => ir::VerticalReference::Margin,
        Some(VerticalReference::OutsideMargin) => ir::VerticalReference::OutsideMargin,
        Some(VerticalReference::Page) => ir::VerticalReference::Page,
        Some(VerticalReference::TopMargin) => ir::VerticalReference::TopMargin,
        Some(VerticalReference::Paragraph) | None => ir::VerticalReference::Paragraph,
    };
    let placement = match anchor.vertical_align() {
        Some(align) => ir::VerticalPlacement::Align(match align {
            AnchorVerticalAlign::Top => ir::AnchorVerticalAlign::Top,
            AnchorVerticalAlign::Bottom => ir::AnchorVerticalAlign::Bottom,
            AnchorVerticalAlign::Center => ir::AnchorVerticalAlign::Center,
            AnchorVerticalAlign::Inside => ir::AnchorVerticalAlign::Inside,
            AnchorVerticalAlign::Outside => ir::AnchorVerticalAlign::Outside,
        }),
        None => ir::VerticalPlacement::Offset(anchor.vertical_offset().unwrap_or(Pt(0.0))),
    };
    ir::VerticalAnchor::default()
        .with_relative_to(relative_to)
        .with_placement(placement)
}

/// How text wraps; not at all when the file does not say.
fn wrap(wrap: Option<WrapKind>) -> ir::Wrap {
    match wrap {
        Some(WrapKind::Square) => ir::Wrap::Square,
        Some(WrapKind::Tight) => ir::Wrap::Tight,
        Some(WrapKind::Through) => ir::Wrap::Through,
        Some(WrapKind::TopAndBottom) => ir::Wrap::TopAndBottom,
        Some(WrapKind::None) | None => ir::Wrap::None,
    }
}

/// On which sides text wraps; on both when the file does not say.
fn wrap_side(side: Option<WrapSide>) -> ir::WrapSide {
    match side {
        Some(WrapSide::Left) => ir::WrapSide::Left,
        Some(WrapSide::Right) => ir::WrapSide::Right,
        Some(WrapSide::Largest) => ir::WrapSide::Largest,
        Some(WrapSide::BothSides) | None => ir::WrapSide::BothSides,
    }
}

/// Whether the lines of `text_box` run past its sides rather than wrap there. Vertical text is
/// drawn across, where the side it does not wrap at in Word is not the side of the box: it
/// wraps, so that it stays inside a narrow box.
fn runs_past_sides(text_box: TextBox<'_>) -> bool {
    !text_box.wraps_text() && text_box.text_direction() == TextBoxDirection::Horizontal
}

/// How tall the frame of `text_box` is, whose text is `whole` in the IR or lacks something of
/// Word's, and may keep `apart` paragraphs that Word joins. Word cuts off or fits the text as it
/// lays it out itself. Where ours is laid out otherwise, its height says nothing of Word's: the
/// frame keeps the height written, and no text is cut off. That is so for a chain of boxes,
/// whose text is all in the first, vertical text, columns, WordArt and paragraphs kept apart;
/// and, for a box fitted to its text, where something is left out or the box is shaped, since
/// Word keeps the text inside the shape.
fn text_box_fit(text_box: TextBox<'_>, whole: bool, apart: bool) -> ir::TextBoxFit {
    let otherwise = apart
        || text_box.is_linked()
        || text_box.text_direction() != TextBoxDirection::Horizontal
        || text_box.columns() > 1
        || text_box.is_word_art();
    if otherwise {
        ir::TextBoxFit::RunsOn
    } else if !text_box.grows_to_fit() {
        ir::TextBoxFit::Cut
    } else if whole && !text_box.is_shaped() {
        ir::TextBoxFit::ToText
    } else {
        ir::TextBoxFit::RunsOn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_images_by_their_signature_whatever_the_package_calls_them() {
        let other = |name: &str| ir::ImageFormat::Other(name.into());
        let octets = "application/octet-stream";
        // An EMF's header record says " EMF" at byte 40 ([MS-EMF] 2.3.4.2).
        let mut emf = vec![1, 0, 0, 0];
        emf.resize(40, 0);
        emf.extend_from_slice(b" EMF");
        let cases: [(&[u8], ir::ImageFormat); 8] = [
            (b"\x89PNG\r\n\x1a\n", ir::ImageFormat::Png),
            (b"\xFF\xD8\xFF\xE0", ir::ImageFormat::Jpeg),
            (b"GIF89a", other("gif")),
            (b"BM\0\0", other("bmp")),
            (b"II*\0", other("tiff")),
            (b"MM\0*", other("tiff")),
            (&emf, ir::ImageFormat::Emf),
            (&[0xD7, 0xCD, 0xC6, 0x9A], ir::ImageFormat::Wmf),
        ];
        for (bytes, expected) in cases {
            assert_eq!(format(octets, bytes), expected, "{bytes:?}");
        }
        // Without a signature, the content type: an EMF whose header lacks " EMF", or a WMF
        // without the header that places it.
        assert_eq!(format("image/x-emf", &[1, 0, 0, 0]), ir::ImageFormat::Emf);
        assert_eq!(format("image/x-wmf", &[1, 0, 9, 0]), ir::ImageFormat::Wmf);
        assert_eq!(format("image/svg+xml", b"<svg"), other("svg"));
        assert_eq!(format("", b"?"), other("unknown"));
    }
}
