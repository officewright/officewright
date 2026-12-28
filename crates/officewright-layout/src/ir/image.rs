//! Images, inline and anchored: the image data a document holds once, the pictures that
//! show it, and the position of floating objects.

use std::sync::Arc;

use officewright_core::{Color, Pt};

use super::macros::{ir_struct, no_rules};
use super::rules;
use super::walk::{Check, Checker, Clamp, Clamper};
use super::{Block, Border, ImageId, RunStyleId, Shape};
use crate::Result;

ir_struct! {
    /// The bytes of an image, which every picture that shows it shares.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ImageData {
        /// The format, as the producer found it.
        ref format: ImageFormat => with_format;
        /// The file as the document holds it.
        ref bytes: Arc<[u8]> => with_bytes;
    }
}

impl ImageData {
    /// Image data of this format.
    pub fn new(format: ImageFormat, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            format,
            bytes: bytes.into(),
        }
    }
}

/// The format of an image.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImageFormat {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// EMF, an enhanced metafile of Windows. Drawn as vector graphics; what it holds and the
    /// layout does not draw is reported.
    Emf,
    /// WMF, the older metafile of Windows, with or without the header that places it. Drawn
    /// like EMF.
    Wmf,
    /// Any other, by a short name such as `gif` or `svg`. Shown as a placeholder of the
    /// same size, and reported.
    Other(String),
}

ir_struct! {
    /// A picture: an image, cropped, turned and mirrored, filling the frame of the
    /// object that shows it ([`InlineObject`] or [`AnchoredObject`]).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Picture {
        /// The image.
        copy image: ImageId => with_image;
        /// The part of the image that is shown (`a:srcRect`, whose values are thousandths of a
        /// percent); `None` for all of it.
        copy crop: Option<Crop> => with_crop;
        /// The rotation clockwise, in degrees (`a:xfrm`'s `rot` counts 60000 to a degree,
        /// clockwise as in Word, MS-OI29500 2.1.1283 a). A negative value turns
        /// counter-clockwise; nothing brings it within a turn. What the crop leaves is
        /// mirrored first and turned then, about the centre of the frame. One turned by about a
        /// quarter takes the room of its turned frame, of the same centre, in its line and from
        /// the text around it, in Word 2010's mode and later. An EMF or WMF picture is drawn
        /// upright and not mirrored, and takes the room of its upright frame.
        copy rotation: f64 => with_rotation;
        /// Whether the picture is mirrored left to right.
        copy flip_horizontal: bool => with_flip_horizontal;
        /// Whether the picture is mirrored top to bottom.
        copy flip_vertical: bool => with_flip_vertical;
    }
    check note_crop;
}

/// Notes the picture's crop for [`Document::validated`](super::Document::validated).
fn note_crop(picture: &Picture, checker: &mut Checker<'_>) -> Result<()> {
    if let Some(crop) = picture.crop {
        checker.add_crop(picture.image, crop);
    }
    Ok(())
}

impl Picture {
    /// The whole image, not turned or mirrored.
    pub fn new(image: ImageId) -> Self {
        Self {
            image,
            crop: None,
            rotation: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
        }
    }
}

ir_struct! {
    /// A text box (`wps:txbx` in DrawingML, `v:textbox` in VML): text laid out in the frame
    /// of the object that shows it ([`InlineObject`] or [`AnchoredObject`]), inside its
    /// insets, on the box's fill and inside its outline. Its paragraphs are laid out as a
    /// small story of their own: their list labels count from the box's start. Tables in
    /// a box, and floating objects in its paragraphs, are left out and reported; so is text
    /// that is turned, runs vertically or flows on into a linked box, which the producer
    /// reports.
    ///
    /// A text box holds no text box: `Document::validate` refuses one, as Word holds none.
    ///
    /// ```
    /// use officewright_core::{Color, Pt};
    /// use officewright_layout::ir::{
    ///     AnchoredObject, Border, Document, HorizontalAnchor, HorizontalReference, Inline,
    ///     Insets, ObjectContent, PageSetup, Paragraph, RunStyle, Section, Size, TextBox,
    ///     TextBoxAnchor, VerticalAnchor, VerticalPlacement, VerticalReference,
    /// };
    ///
    /// let mut document = Document::default();
    /// let style = document.add_run_style(RunStyle::default());
    /// let address = Paragraph::new(style).with_inlines([Inline::text("Main Street 1", style)]);
    /// // An address in a box with a thin black outline, its text centred down the box.
    /// let text_box = TextBox::new()
    ///     .with_blocks([address.into()])
    ///     .with_insets(Insets::default().with_left(Pt(7.2)).with_right(Pt(7.2)))
    ///     .with_anchor(TextBoxAnchor::Center)
    ///     .with_fill(Some(Color::WHITE))
    ///     .with_outline(Some(Border::default().with_width(Pt(0.5))));
    /// let object = AnchoredObject::new(
    ///     ObjectContent::text_box(text_box),
    ///     Size::new(Pt(180.0), Pt(60.0)),
    ///     HorizontalAnchor::default().with_relative_to(HorizontalReference::Margin),
    ///     VerticalAnchor::default()
    ///         .with_relative_to(VerticalReference::Margin)
    ///         .with_placement(VerticalPlacement::Offset(Pt(36.0))),
    /// );
    /// let anchor = Paragraph::new(style).with_inlines([Inline::anchored(object)]);
    /// document.add_section(Section::new(PageSetup::default()).with_blocks([anchor.into()]));
    /// document.validate()?;
    /// # Ok::<(), officewright_layout::Error>(())
    /// ```
    #[derive(Clone, Debug, PartialEq)]
    pub struct TextBox {
        /// What the box holds, in reading order. Only its paragraphs are drawn yet.
        vec blocks: Block = Vec::new() => with_blocks;
        /// The room between the frame and the text on each side (`wps:bodyPr`'s `lIns`,
        /// `tIns`, `rIns` and `bIns`, `v:textbox`'s `inset`). The default is DrawingML's
        /// for attributes the document leaves out: 7.2 pt at the left and right, 3.6 pt at
        /// the top and bottom (ECMA-376 Part 1, §21.1.2.1.1).
        copy insets: Insets = Insets {
            left: Pt(7.2),
            top: Pt(3.6),
            right: Pt(7.2),
            bottom: Pt(3.6),
        } => with_insets, check insets_non_negative;
        /// Where the text is down the box when it is shorter than the box
        /// (`wps:bodyPr`'s `anchor`; in VML, `v-text-anchor` in the style of the
        /// `v:textbox` or, where Word writes it, of its shape).
        copy anchor: TextBoxAnchor = TextBoxAnchor::Top => with_anchor;
        /// How tall the frame is, and what becomes of text taller than it.
        copy fit: TextBoxFit = TextBoxFit::Cut => with_fit;
        /// The colour the box is filled with, behind its text; `None` for none.
        copy fill: Option<Color> = None => with_fill;
        /// The line drawn along the frame, centred on it; `None` for none. Its `space` and
        /// `shadow` are not used.
        copy outline: Option<Border> = None => with_outline;
    }
}

impl TextBox {
    /// An empty box, with DrawingML's default insets, its text at the top, neither
    /// filled nor outlined.
    pub fn new() -> Self {
        Self::default()
    }
}

/// How tall the frame of a text box is, and what becomes of text taller than the room inside
/// its insets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextBoxFit {
    /// The frame is as tall as the object that shows the box says, and text taller than the
    /// room is cut off at the bottom inset. Word's render of
    /// `word-rules/E-textbox-anchor.docx` (cases 04 to 06) shows that text is cut off,
    /// though the default of `vertOverflow` is `overflow`, and that the frame is not where;
    /// that the inset is, not the end of the last whole line, is a hypothesis, and so is that
    /// a box whose insets leave no room cuts nothing off.
    #[default]
    Cut,
    /// The frame is as tall as the text needs, whatever the object says (`a:spAutoFit`; in
    /// VML, `mso-fit-shape-to-text` in the style of the `v:textbox`): the text with the
    /// insets above and below it, which hold the reach of the outline into the frame.
    /// Word's render of `word-rules/E-textbox-autofit.docx` shows it (cases 01, 02 and 04).
    /// A box that holds a table, which is not drawn yet, or no paragraph is taken as
    /// [`RunsOn`](Self::RunsOn).
    ToText,
    /// The frame is as tall as the object says, and text taller than the room runs on past
    /// its bottom. For a box whose text is not laid out here as Word lays it out, such as
    /// vertical text drawn across or text that Word does not wrap: to cut it off would hide text that Word shows.
    RunsOn,
}

/// Where the text of a text box is down the box (ST_TextAnchoringType, without `just` and
/// `dist`, which the producer passes as `Center` and `Top`). Centred text has half the room
/// the text leaves in the box above it, and bottom text all of it. Text taller than the room
/// inside the insets starts at its top with every anchor. Word's render of
/// `word-rules/E-textbox-anchor.docx` shows all three.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextBoxAnchor {
    /// At the top.
    #[default]
    Top,
    /// Centred.
    Center,
    /// At the bottom.
    Bottom,
}

/// What a drawing object shows, in a line of text or floating.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ObjectContent {
    /// A picture.
    Picture(Picture),
    /// A text box, boxed so that it makes no inline larger ([`ObjectContent::text_box`]).
    TextBox(Box<TextBox>),
    /// A shape: a rectangle or a line.
    Shape(Shape),
}

impl ObjectContent {
    /// A text box.
    pub fn text_box(text_box: TextBox) -> Self {
        Self::TextBox(Box::new(text_box))
    }
}

impl Check for ObjectContent {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        match self {
            Self::Picture(picture) => picture.check(checker),
            Self::TextBox(text_box) => {
                checker.enter_text_box()?;
                text_box.check(checker)?;
                checker.leave_text_box();
                Ok(())
            }
            Self::Shape(shape) => shape.check(checker),
        }
    }
}

impl Clamp for ObjectContent {
    fn clamp(&mut self, clamper: &mut Clamper) {
        match self {
            Self::Picture(picture) => picture.clamp(clamper),
            Self::TextBox(text_box) => {
                if clamper.enter_text_box() {
                    text_box.clamp(clamper);
                    clamper.leave_text_box();
                }
            }
            Self::Shape(shape) => shape.clamp(clamper),
        }
    }
}

ir_struct! {
    /// A drawing object in a line of text (`wp:inline`): a frame that sits on the
    /// baseline like a large character, with what it shows.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InlineObject {
        /// What the object shows.
        ref content: ObjectContent => with_content;
        /// The size of its frame (`wp:extent`).
        copy size: Size => with_size;
        /// How far effects such as shadows reach beyond the frame on each side
        /// (`wp:effectExtent`), beyond the turned frame of a picture that takes the room of
        /// that ([`Picture::rotation`]); the object takes this much more room in the line. Word
        /// adds `l`, `r` and `t` at the left, right and top, where the standard says
        /// bottom (MS-OI29500 2.1.1352 a).
        copy effect_extent: Insets => with_effect_extent;
        /// Whether, in its paragraph's first line, the object is drawn as much higher as
        /// the paragraph's space before laid out above that line, which the line keeps:
        /// Word draws an inline VML text box from the paragraph's top, above its space
        /// before, as its render of `word-rules/E-textbox-vml-inline.docx` shows (#521).
        /// Where a page or column break drops the space, the object is drawn where it would
        /// be without it. In a table cell or a text box it is not raised either, though the
        /// space is laid out there: a hypothesis until a Word render shows such a box there.
        copy raised_by_space_before: bool => with_raised_by_space_before;
        /// The style of the run that holds the object: a line of inline objects alone is no
        /// lower than an empty line in that style (Word's render of
        /// `word-rules/E-object-line-height.docx`, #729). `None` takes the style of the
        /// paragraph's mark.
        copy style: Option<RunStyleId> => with_style;
        /// How the object follows the room between its paragraph's indents, where it takes
        /// all of that room whatever its width, as a horizontal rule does (`o:hr`); `None`
        /// for an object that takes the room of its own size.
        copy line_room: Option<LineRoom> => with_line_room;
    }
}

ir_struct! {
    /// How an inline object that takes all the room between its paragraph's indents follows
    /// a table cell that leaves its text less room than its margins do, for its borders or in
    /// columns narrower than the grid says. The producer gives its size and its
    /// [`effect_extent`](InlineObject::effect_extent) for the room inside the margins in the
    /// grid's columns; which borders a cell has beside its text and how wide its columns are,
    /// the layout alone knows.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct LineRoom {
        /// Where the object stands in the room, and past which end of it an object wider than
        /// the room reaches: `Left` for any value but `Center` and `Right`.
        copy alignment: AnchorHorizontalAlign = AnchorHorizontalAlign::Left => with_alignment;
        /// What its width follows.
        copy width: LineRoomWidth = LineRoomWidth::Own => with_width;
    }
}

/// What the width of an object that takes all the room of its line follows ([`LineRoom`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LineRoomWidth {
    /// Nothing: it has a width of its own.
    #[default]
    Own,
    /// The room, all of it or a share, so that a narrower room makes it narrower.
    Room,
    /// The text of its section, all of it or a share, so that it can reach far past the room, as
    /// a horizontal rule in a table cell does from Word 2013 on (Word's render of
    /// `word-rules/E-rule-cell-width.docx`).
    Section,
}

impl InlineObject {
    /// An object showing this content in a frame of this size, without effects, drawn
    /// in its line.
    pub fn new(content: ObjectContent, size: Size) -> Self {
        Self {
            content,
            size,
            effect_extent: Insets::default(),
            raised_by_space_before: false,
            style: None,
            line_room: None,
        }
    }

    /// Its size and the room its effects take, in a line with `narrower` less room than they
    /// are given for: those it has, but for an object that takes all the room of its line
    /// ([`line_room`](Self::line_room)), which takes what the line has.
    ///
    /// Such an object follows the borders of its cell. In columns narrower than the grid says it
    /// stays where the grid's columns would have it as long as it ends inside the room of the
    /// line; else it is aligned in that room, and no wider than it where its width follows the
    /// room. A line with no room at all changes nothing. One that is wider than the line then,
    /// or has a width of its own that is, takes more than the line has, so that the report says
    /// it, but its column needs no more for it. Hypotheses: no page of Word shows a rule in such
    /// a column (#1009).
    pub(crate) fn placed(&self, narrower: Narrower) -> (Size, Insets) {
        let (size, effects) = (self.size, self.effect_extent);
        let given = effects.left().0 + size.width().0 + effects.right().0;
        let beside = given - narrower.borders.0;
        let Some(line) = self.line_room else {
            return (size, effects);
        };
        let Some(columns) = narrower.columns else {
            let right = effects.right().0 - narrower.borders.0;
            return (size, effects.with_right(Pt(right)));
        };
        let room = beside - columns.0;
        if room <= 0.0 || room >= given {
            return (size, effects);
        }
        let mut width = match line.width() {
            LineRoomWidth::Room => size.width().0 / given * beside,
            LineRoomWidth::Own | LineRoomWidth::Section => size.width().0,
        };
        let start_in = |room: f64, width: f64| match line.alignment() {
            AnchorHorizontalAlign::Center => (room - width) / 2.0,
            AnchorHorizontalAlign::Right => room - width,
            _ => 0.0,
        };
        let mut start = start_in(beside, width);
        if start + width > room {
            if line.width() == LineRoomWidth::Room {
                width = width.min(room);
            }
            start = start_in(room, width);
        }
        let taken = match line.width() {
            LineRoomWidth::Own => width.max(room),
            LineRoomWidth::Room | LineRoomWidth::Section => room,
        };
        (
            size.with_width(Pt(width)),
            effects
                .with_left(Pt(start))
                .with_right(Pt(taken - width - start)),
        )
    }
}

/// How much less room a table cell leaves its text than its margins do in columns as wide as
/// the grid says, which is the room a horizontal rule is given for ([`InlineObject::placed`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Narrower {
    /// What the borders beside the text take of it.
    pub(crate) borders: Pt,
    /// How much narrower its columns are than the grid says, or `None` while they are fitted to
    /// what the text needs, and outside a table cell.
    pub(crate) columns: Option<Pt>,
}

ir_struct! {
    /// A width and a height. Lengths beyond what a file can hold (32-bit counts of
    /// EMUs, about 169,000 pt) are left to the layout, like any other size far beyond a
    /// page.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Size {
        /// The width.
        copy width: Pt = Pt(0.0) => with_width, check rules::non_negative;
        /// The height.
        copy height: Pt = Pt(0.0) => with_height, check rules::non_negative;
    }
}

impl Size {
    /// This width and height.
    pub fn new(width: Pt, height: Pt) -> Self {
        Self { width, height }
    }
}

ir_struct! {
    /// Lengths at the four sides of a box, left and right as on the page.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Insets {
        /// At the left.
        copy left: Pt = Pt(0.0) => with_left;
        /// At the top.
        copy top: Pt = Pt(0.0) => with_top;
        /// At the right.
        copy right: Pt = Pt(0.0) => with_right;
        /// At the bottom.
        copy bottom: Pt = Pt(0.0) => with_bottom;
    }
}

ir_struct! {
    /// The part of an image a picture shows, as shares of the image's width and height
    /// cut off at each side: 0.1 cuts off a tenth. A negative share adds empty room.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Crop {
        /// At the left.
        copy left: f64 = 0.0 => with_left;
        /// At the top.
        copy top: f64 = 0.0 => with_top;
        /// At the right.
        copy right: f64 = 0.0 => with_right;
        /// At the bottom.
        copy bottom: f64 = 0.0 => with_bottom;
    }
}

ir_struct! {
    /// A floating object (`wp:anchor`), anchored to the paragraph it appears in, drawn at
    /// its position. The body text after its anchor wraps around it as [`Wrap`] and
    /// [`WrapSide`] say. A position Word writes as `simplePos` the producer passes as
    /// offsets from the page on both axes.
    ///
    /// ```
    /// use officewright_core::Pt;
    /// use officewright_layout::ir::{
    ///     AnchorHorizontalAlign, AnchoredObject, Document, HorizontalAnchor,
    ///     HorizontalPlacement, HorizontalReference, ImageData, ImageFormat, Inline,
    ///     ObjectContent, PageSetup, Paragraph, Picture, RunStyle, Section, Size,
    ///     VerticalAnchor, VerticalPlacement, VerticalReference,
    /// };
    ///
    /// let mut document = Document::default();
    /// let style = document.add_run_style(RunStyle::default());
    /// let logo = document.add_image(ImageData::new(ImageFormat::Png, b"\x89PNG\r\n\x1a\n".to_vec()));
    /// // A logo at the right edge of the page, a quarter inch below the top edge.
    /// let object = AnchoredObject::new(
    ///     ObjectContent::Picture(Picture::new(logo)),
    ///     Size::new(Pt(120.0), Pt(36.0)),
    ///     HorizontalAnchor::default()
    ///         .with_relative_to(HorizontalReference::Page)
    ///         .with_placement(HorizontalPlacement::Align(AnchorHorizontalAlign::Right)),
    ///     VerticalAnchor::default()
    ///         .with_relative_to(VerticalReference::Page)
    ///         .with_placement(VerticalPlacement::Offset(Pt(18.0))),
    /// );
    /// let header = Paragraph::new(style).with_inlines([Inline::anchored(object)]);
    /// document.add_section(Section::new(PageSetup::default()).with_blocks([header.into()]));
    /// document.validate()?;
    /// # Ok::<(), officewright_layout::Error>(())
    /// ```
    #[derive(Clone, Debug, PartialEq)]
    pub struct AnchoredObject {
        /// What the object shows.
        ref content: ObjectContent => with_content;
        /// The size of its frame (`wp:extent`).
        copy size: Size => with_size;
        /// How far effects reach beyond the frame on each side (`wp:effectExtent`, read as
        /// in [`InlineObject::effect_extent`]); text wrapped around the object stays out of
        /// them too.
        copy effect_extent: Insets => with_effect_extent;
        /// Where it is across the page.
        copy horizontal: HorizontalAnchor => with_horizontal;
        /// Where it is down the page.
        copy vertical: VerticalAnchor => with_vertical;
        /// How text wraps around it.
        copy wrap: Wrap => with_wrap;
        /// On which of its sides text wrapped square, tight or through goes
        /// (`wrapText`; VML's `side`).
        copy wrap_side: WrapSide => with_wrap_side;
        /// The outline that text wrapped tight or through goes around, as its points in
        /// order (`wp:wrapPolygon`; VML's `wrapcoords`); none for the frame. Text wrapped
        /// square or top and bottom goes around the frame whatever this says.
        vec wrap_polygon: WrapPoint => with_wrap_polygon;
        /// Whether it is drawn behind the text instead of in front.
        copy behind_text: bool => with_behind_text;
        /// Whether, anchored in a table cell, it is positioned within the cell.
        copy layout_in_cell: bool => with_layout_in_cell;
        /// Whether it may overlap other floating objects.
        copy allow_overlap: bool => with_allow_overlap;
        /// Its place in the stack of floating objects: higher is in front
        /// (`relativeHeight`).
        copy z_order: u32 => with_z_order;
        /// The space kept free between it and wrapping text (`distT` and the others, 0 when
        /// the file leaves one out).
        copy distances: Insets => with_distances, check insets_non_negative;
    }
}

impl AnchoredObject {
    /// An object with this content, frame size and position, without effects, in front
    /// of the text, without wrapping (text wrapped around it would go on both sides),
    /// positioned within a table cell when anchored in one, allowed to overlap other
    /// objects, at the bottom of the stack and with no distances. WordprocessingML requires
    /// the wrapping, `behindDoc`, `layoutInCell`, `allowOverlap` and `relativeHeight`, so
    /// the producer passes the document's.
    pub fn new(
        content: ObjectContent,
        size: Size,
        horizontal: HorizontalAnchor,
        vertical: VerticalAnchor,
    ) -> Self {
        Self {
            content,
            size,
            effect_extent: Insets::default(),
            horizontal,
            vertical,
            wrap: Wrap::None,
            wrap_side: WrapSide::BothSides,
            wrap_polygon: Vec::new(),
            behind_text: false,
            layout_in_cell: true,
            allow_overlap: true,
            z_order: 0,
            distances: Insets::default(),
        }
    }
}

ir_struct! {
    /// A point of the outline that text wrapped tight or through goes around
    /// ([`AnchoredObject::wrap_polygon`]): where it is across and down the object's frame,
    /// as shares of the frame's width and height from its top left corner. Office reads a
    /// wrapping polygon's points in a space of 21600 by 21600 over the frame (MS-OI29500's
    /// notes on ECMA-376 Part 1, §20.4.2.9 and §20.4.2.14), so that the producer passes
    /// `x / 21600` and `y / 21600`. A point may lie outside the frame. The outline of a picture
    /// turns as the picture is drawn turned.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct WrapPoint {
        /// Across, 0 at the frame's left edge and 1 at its right.
        copy x: f64 = 0.0 => with_x;
        /// Down, 0 at the frame's top edge and 1 at its bottom.
        copy y: f64 = 0.0 => with_y;
    }
}

pub(super) fn insets_non_negative(insets: &Insets, checker: &mut Checker<'_>) -> Result<()> {
    for (side, value) in [
        ("left", insets.left),
        ("top", insets.top),
        ("right", insets.right),
        ("bottom", insets.bottom),
    ] {
        checker.enter(side);
        rules::non_negative(&value, checker)?;
        checker.leave();
    }
    Ok(())
}

ir_struct! {
    /// The position of an anchored object across the page (`wp:positionH`). The element is
    /// required, so its defaults here are only a starting point: 0 pt from the column.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct HorizontalAnchor {
        /// What the position is measured from.
        copy relative_to: HorizontalReference = HorizontalReference::Column => with_relative_to;
        /// Where the object is against it.
        copy placement: HorizontalPlacement = HorizontalPlacement::Offset(Pt(0.0))
            => with_placement;
    }
}

ir_struct! {
    /// The position of an anchored object down the page (`wp:positionV`). The element is
    /// required, so its defaults here are only a starting point: 0 pt from the paragraph.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct VerticalAnchor {
        /// What the position is measured from.
        copy relative_to: VerticalReference = VerticalReference::Paragraph => with_relative_to;
        /// Where the object is against it.
        copy placement: VerticalPlacement = VerticalPlacement::Offset(Pt(0.0))
            => with_placement;
    }
}

/// What an anchored object's position across the page is measured from (ST_RelFromH).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HorizontalReference {
    /// The anchor's place in its line.
    Character,
    /// The column the anchor is in.
    #[default]
    Column,
    /// The margin on the inner side: left on odd pages, right on even ones.
    InsideMargin,
    /// The left margin.
    LeftMargin,
    /// The area between the left and right margins.
    Margin,
    /// The margin on the outer side.
    OutsideMargin,
    /// The page.
    Page,
    /// The right margin.
    RightMargin,
}

/// What an anchored object's position down the page is measured from (ST_RelFromV).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum VerticalReference {
    /// The bottom margin.
    BottomMargin,
    /// The margin on the inner side of the page.
    InsideMargin,
    /// The line the anchor is in.
    Line,
    /// The area between the top and bottom margins.
    Margin,
    /// The margin on the outer side of the page.
    OutsideMargin,
    /// The page.
    Page,
    /// The paragraph the anchor is in. MS-OI29500 2.1.1355 a says Word does not allow
    /// it, but Word writes it.
    #[default]
    Paragraph,
    /// The top margin.
    TopMargin,
}

/// Where an anchored object is across its reference.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum HorizontalPlacement {
    /// This far from the reference's left edge, rightwards.
    Offset(Pt),
    /// Aligned within the reference.
    Align(AnchorHorizontalAlign),
}

/// Where an anchored object is down its reference.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum VerticalPlacement {
    /// This far from the reference's top edge, downwards.
    Offset(Pt),
    /// Aligned within the reference.
    Align(AnchorVerticalAlign),
}

/// How an anchored object aligns across its reference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AnchorHorizontalAlign {
    /// At the left.
    #[default]
    Left,
    /// Centred.
    Center,
    /// At the right.
    Right,
    /// On the inner side: left on odd pages, right on even ones.
    Inside,
    /// On the outer side.
    Outside,
}

/// How an anchored object aligns down its reference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AnchorVerticalAlign {
    /// At the top.
    #[default]
    Top,
    /// Centred.
    Center,
    /// At the bottom.
    Bottom,
    /// On the inner side.
    Inside,
    /// On the outer side.
    Outside,
}

/// How text wraps around an anchored object: the lines of its paragraph and of the
/// paragraphs after it on its page go beside it or below it, its distances away, as beside
/// a floating table. Lines above its paragraph, tables and the text of footnotes do not wrap
/// around it yet, nor does text around the floating objects of headers, footers and notes:
/// they run over or under it, and that is reported. The text of headers and footers is laid
/// out without regard to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Wrap {
    /// It does not: the object is in front of the text or behind it.
    #[default]
    None,
    /// Text is above and below, not beside it.
    TopAndBottom,
    /// Text flows around its bounding box.
    Square,
    /// Text flows around its outline. Laid out as [`Square`](Self::Square), around the
    /// frame, and reported.
    Tight,
    /// Text flows around its outline and into open parts of it. Laid out as
    /// [`Square`](Self::Square), around the frame, and reported.
    Through,
}

/// On which sides of an anchored object text wrapped around it goes (ST_WrapText), where
/// it has room. A line beside an object that lets text go on both sides, with room on
/// both, takes both: its text fills the part left of the object, then goes on in the part
/// right of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WrapSide {
    /// On both sides.
    #[default]
    BothSides,
    /// On the left only.
    Left,
    /// On the right only.
    Right,
    /// On the side with more room only.
    Largest,
}

impl Check for HorizontalPlacement {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        match self {
            Self::Offset(offset) => offset.check(checker),
            Self::Align(_) => Ok(()),
        }
    }
}

impl Check for VerticalPlacement {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        match self {
            Self::Offset(offset) => offset.check(checker),
            Self::Align(_) => Ok(()),
        }
    }
}

impl Clamp for HorizontalPlacement {
    fn clamp(&mut self, _: &mut Clamper) {}
}

impl Clamp for VerticalPlacement {
    fn clamp(&mut self, _: &mut Clamper) {}
}

no_rules!(
    ImageFormat,
    Arc<[u8]>,
    HorizontalReference,
    VerticalReference,
    AnchorHorizontalAlign,
    AnchorVerticalAlign,
    TextBoxAnchor,
    TextBoxFit,
    Wrap,
    WrapSide,
    LineRoomWidth
);
