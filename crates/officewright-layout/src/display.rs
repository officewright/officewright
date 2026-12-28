//! The display list: what laid-out paragraphs draw, as glyph runs, filled rectangles,
//! lines and images, in page coordinates (points from the top left corner of the page,
//! y down), for a painter to draw.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::ops::Range;
use std::sync::Arc;

use officewright_core::{Color, Pt};
use officewright_font::{FaceId, FontFace, GlyphId};

use crate::borders::{self, Stroke, Strokes};
use crate::edges::{off_page, past_lines, rotation};
use crate::fonts::{Choice, Fonts};
use crate::ir::{
    AnchorHorizontalAlign, AnchorVerticalAlign, AnchoredObject, Block, Border, BorderStyle,
    ColorValue, CompatFlag, CompatMode, Crop, Document, HorizontalAnchor, HorizontalPlacement,
    HorizontalReference, ImageFormat, ImageId, Inline, Insets, LineDash, LineSpacing, LinkTarget,
    ObjectContent, Paragraph, ParagraphProps, RunStyle, Shading, ShadingPattern, Shape,
    ShapeGeometry, Size, TabKind, TabLeader, TablePosition, TextBox, TextBoxAnchor, TextBoxFit,
    UnderlineKind, VerticalAnchor, VerticalPlacement, VerticalPosition, VerticalReference, Wrap,
};
use crate::itemize::{Item, Itemized, TextRun, drawn_size, script_offset};
use crate::lines::{EPSILON, Piece, PieceKind, PlacedGlyph, inline_at, no_font};
use crate::links::MIN_LINK;
use crate::metrics::{TypoRule, line_metrics};
use crate::paragraph::{
    BoxBorders, ParagraphLayout, border_measure, border_room, border_strokes, own_space_after,
    own_space_before, same_border_box,
};
use crate::report::{Location, ReportKind};
use crate::shape::ShapingFace;
use crate::tables::{border_line, dashed_line};
use crate::wrap::Exclusion;

/// A dot of the 600 dpi printer Word lays out for, in points: Word measures a face in
/// whole dots to shift superscripts and subscripts ([`rise_at`]).
const DOT: f64 = 72.0 / 600.0;

/// The width of the line a bar tab draws, as Word's reference of `E-bar-tab.docx` shows
/// it (#309).
const BAR_TAB_WIDTH: Pt = Pt(0.14);

/// What is reported of a floating object or table of a header, footer or note that Word
/// lays text around.
pub(crate) const NOT_AROUND_FRAME_FLOATS: &str = "text does not wrap around the floating \
    objects of headers, footers and notes yet: it runs over or under them";

/// What is reported of a picture turned by about a quarter that gets the room of its upright
/// frame, where its turned one reaches past that.
const ROOM_OF_UPRIGHT_FRAME: &str = "text leaves pictures turned by about 90 or 270 degrees the \
    room of their upright frame in the compatibility modes of Word 2007 and older: they may cover \
    text";

/// How far the turned frame of a picture may reach past the room it gets before that is
/// reported: the effects Word writes for a turned picture, which make that room as high as
/// what it draws, end up to 1.2 pt before it, 15.4 pt past the frame of 210 by 177 pt that
/// LibreOffice's `tdf103001.docx` turns by 90 degrees, which needs 16.6.
const SHORT_EFFECTS: f64 = 1.5;

/// Whether a picture of image `image` of `document` is drawn upright and not mirrored however
/// the document turns and mirrors it: an EMF or WMF picture, as the vector graphics it holds or
/// as the grey box of one that cannot be drawn. The painter and all that measures pictures ask
/// here, so that a picture has the room of what is drawn.
pub(crate) fn drawn_upright(document: &Document, image: ImageId) -> bool {
    document
        .image(image)
        .is_some_and(|data| matches!(data.format(), ImageFormat::Emf | ImageFormat::Wmf))
}

/// How many degrees a picture of image `image`, which `document` turns by `rotation`, is drawn
/// turned clockwise about the middle of its frame ([`drawn_upright`]).
pub(crate) fn drawn_rotation(document: &Document, image: ImageId, rotation: f64) -> f64 {
    if drawn_upright(document, image) {
        0.0
    } else {
        rotation
    }
}

/// Whether what is turned by `rotation` degrees is turned by about a quarter, one way or the
/// other: from 45 degrees on, up to 135, and from 225 up to 315.
fn by_a_quarter(rotation: f64) -> bool {
    (45.0..135.0).contains(&rotation.rem_euclid(180.0))
}

/// Whether `content` is a picture of `document` that has the room of its turned frame, as Word
/// gives it: one drawn turned ([`drawn_rotation`]) by 90, 270 and -90 degrees, but not by 30, in
/// the modes of Word 2013 and 2010 (`E-picture-turned` and `E-picture-turned-14`, cases 01 to
/// 12).
///
/// Hypotheses, which no Word render shows yet (#1009):
///
/// - The frame turns from 45 degrees on ([`by_a_quarter`]). The effects Word writes for a
///   floating DrawingML object (`wp:effectExtent`), what the turned object needs past its
///   frame, are in Word 2010's mode past the turned frame at 45.2 and 110 degrees
///   (LibreOffice's `wrap-tight-through.docx` and `position-and-rotation.docx`) and past the
///   upright one at 31.3 (`fdo75722-dml.docx`).
/// - It does not turn in Word 2007's mode and older ones. For a floating DrawingML picture
///   those effects are there past the upright frame at 75 degrees
///   (`tdf143475_rotatedWord2007image.docx`), and its text would run over the picture if it had
///   the room of its turned frame.
/// - That holds for pictures in line in those modes too, for which the effects tell nothing:
///   Word writes them past the upright frame in Word 2010's mode (`tdf103001.docx`, 90 and 270
///   degrees) as in Word 2007's (`tdf143475_rotatedWord2007imageInline.docx`, 75 degrees), and
///   yet gives such a picture in Word 2010's mode the turned frame with these effects around it
///   (`E-picture-turned-14` case 08).
/// - Pictures written as VML, which has no such effects, follow the same rule as those of
///   DrawingML, floating and in line, in every mode.
fn takes_turned_room(document: &Document, content: &ObjectContent) -> bool {
    document.settings().compat_mode() >= CompatMode::Word2010
        && by_a_quarter(rotation(document, content))
}

/// How far a frame of `size` turned by a quarter about its middle reaches past the upright one
/// at each side, less than nothing where it ends inside that: its width and height exchanged.
fn turned_past_frame(size: Size) -> Insets {
    let across = (size.height().0 - size.width().0) / 2.0;
    Insets::default()
        .with_left(Pt(across))
        .with_top(Pt(-across))
        .with_right(Pt(across))
        .with_bottom(Pt(-across))
}

/// How far the room of an object of `document` that shows `content` in a frame of `size`
/// reaches past that frame at each side, less than nothing where it ends inside the frame: the
/// room the object takes in its line and keeps text out of, and that an alignment positions. It
/// is what the object's `effects` take, and for a picture that has the room of its turned frame
/// ([`takes_turned_room`]) how far that frame reaches past the upright one: it has the same
/// middle, the width and the height exchanged, and the effects lie around it. A picture of 144
/// by 72 pt turned by 90 degrees takes 72 pt of its line and makes it 144 pt high, 216 with
/// effects of 36 pt above and below (`E-picture-turned` cases 09 and 08); floating, its upright
/// frame from 40 to 112 pt below its paragraph, it keeps lines out from 4 to 148 pt (cases 01,
/// 03a, 03b, 05 and 07), and text wrapped square starts its distance past the side of the turned
/// frame (cases 11 and 16). That an alignment positions the turned frame is a hypothesis, as no
/// render shows it.
pub(crate) fn room_past_frame(
    document: &Document,
    (content, size): (&ObjectContent, Size),
    effects: Insets,
) -> Insets {
    if !takes_turned_room(document, content) {
        return effects;
    }
    let turned = turned_past_frame(size);
    Insets::default()
        .with_left(Pt(effects.left().0 + turned.left().0))
        .with_top(Pt(effects.top().0 + turned.top().0))
        .with_right(Pt(effects.right().0 + turned.right().0))
        .with_bottom(Pt(effects.bottom().0 + turned.bottom().0))
}

/// Whether `content`, shown by an object of `document` in a frame of `size`, is a picture turned
/// by about a quarter that has the room of its upright frame ([`takes_turned_room`]), while its
/// turned one reaches past `room`, what text leaves free past the upright one at each side, by
/// more than [`SHORT_EFFECTS`].
fn turned_past_room(
    document: &Document,
    (content, size): (&ObjectContent, Size),
    room: Insets,
) -> bool {
    let turned = turned_past_frame(size);
    let past = |turned: Pt, room: Pt| turned.0 > room.0 + SHORT_EFFECTS;
    by_a_quarter(rotation(document, content))
        && !takes_turned_room(document, content)
        && (past(turned.left(), room.left())
            || past(turned.top(), room.top())
            || past(turned.right(), room.right())
            || past(turned.bottom(), room.bottom()))
}

/// The most glyphs a tab leader is drawn with. A longer one, which only a tiny font in a
/// wide tab makes, is drawn as a dotted, dashed or solid line instead, and reported.
const MAX_LEADER_GLYPHS: usize = 4096;

/// The grid of Word's PDFs, in points: 1/600 in. The pitch of a tab leader is its glyph's
/// advance rounded to it, and the place and thickness of an underline are rounded to it.
const WORD_GRID: f64 = 72.0 / 600.0;

/// The pen of the wave of a wavy underline and of a heavy one, in points whatever the
/// size, as Word's references of `E-underline.docx` (11 pt) and `E-underline-24.docx`
/// (24 pt) show them (#309).
const WAVE_PEN: f64 = 0.24;
const HEAVY_WAVE_PEN: f64 = 0.96;

/// Where the middle of the wave of a wavy underline runs below the baseline, and how far
/// the wave swings above and below it, as shares of the size the run's formatting gives:
/// its middle 0.96 pt below the baseline at 11 pt, from the 0.60 to 1.32 pt that Word's
/// reference of `E-underline.docx` covers, in proportion at 24 pt (`E-underline-24.docx`,
/// #309), both in Calibri. The swing is a hypothesis: those references' rasters suggest
/// about 0.85 of it. Whether a face with other underline metrics moves the wave is a
/// hypothesis too until a Word render.
const WAVE_MIDDLE: f64 = 0.96 / 11.0;
const WAVE_SWING: f64 = 0.36 / 11.0;

/// The most glyphs the leaders of one layout run are drawn with together, so that no
/// number of tabs, lines or pages makes them unbounded: far more than the leaders of a
/// long table of contents take. Past it, leaders are drawn as lines, and reported.
const MAX_RUN_LEADER_GLYPHS: usize = 1 << 18;

/// The most bar tabs a paragraph draws; more are reported.
const MAX_BAR_TABS: usize = 256;

/// The luma below which a background is dark, so that text in the automatic colour is
/// white on it rather than black, in the units of [`luma`]: 0.25 of white's. Word's
/// reference of `E-auto-color.docx` (#309) turns it white on 80 % grey (333333, 0.200)
/// and darker and on blue (0000FF, 002060), and keeps it black on 70 % grey (4D4D4D) and
/// lighter, on 75 % grey (404040, 0.251, in `E-bar-tab.docx`), red (FF0000, 0.299) and
/// green (00B050): the threshold lies in (0.200, 0.251], and 0.25 is darker than 75 %
/// grey. Whether a luma of exactly 0.25 (0B6700, for one) is dark is open: no reference
/// has such a colour.
const DARK_BACKGROUND: u32 = 63_750;

/// How far a paragraph's shading reaches past its outermost indent and its end indent,
/// each side: Word's reference of `E-para-shading.docx` (#309) shades 1.42 to 1.56 pt
/// further, within the rounding of its coordinates.
const SHADING_OUTSET: f64 = 1.5;

/// How far text reaches past the bottom inset of its text box before it is cut off there:
/// less than this shows nowhere.
const CUTS: f64 = 0.05;

/// How far past its frame a text box cut off at its bottom shows its text at the other
/// sides: farther than any page of Word's, whose sides are 22 in at most.
const UNCUT: f64 = 1584.0;

/// A point on a page: from its left edge and from its top edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Point {
    pub(crate) x: Pt,
    pub(crate) y: Pt,
}

/// Something to draw.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DisplayItem {
    Glyphs(GlyphItem),
    /// The leader of a tab, whose glyphs its place on the page decides.
    Leader(LeaderItem),
    /// A rectangle filled with a colour, from its top left corner.
    Rect {
        at: Point,
        width: Pt,
        height: Pt,
        color: Color,
    },
    Line(LineItem),
    Image(ImageItem),
    /// Keeps what follows, up to the `PopClip` that ends it, to a rectangle, from its top
    /// left corner. Clips nest: each `PopClip` ends the last one not yet ended.
    PushClip {
        at: Point,
        width: Pt,
        height: Pt,
    },
    /// Ends the clip of the last `PushClip` not yet ended.
    PopClip,
    /// A link: a click on the rectangle, from its top left corner, goes to `target`.
    Link {
        at: Point,
        width: Pt,
        height: Pt,
        target: Arc<LinkTarget>,
    },
    /// The place a bookmark marks, which links to its name go to.
    Destination {
        at: Point,
        name: Arc<str>,
    },
}

/// Glyphs of one face, size and look, on one baseline.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GlyphItem {
    pub(crate) face: FaceId,
    pub(crate) size: Pt,
    pub(crate) color: Color,
    /// The character scale (`w:w`): 1.0 is none.
    pub(crate) h_scale: f64,
    /// Bold the face lacks, drawn by stroking the outlines.
    pub(crate) synthetic_bold: bool,
    /// Italic the face lacks, drawn by slanting the glyphs.
    pub(crate) synthetic_italic: bool,
    /// The face stands in for a font whose PDF Word writes with its typographic ascent
    /// (Carlito for Calibri): the PDF draws the run with a font that gives the face's own.
    pub(crate) typographic_ascent: bool,
    /// Where the run starts, on its baseline.
    pub(crate) origin: Point,
    pub(crate) clusters: Vec<Cluster>,
}

/// The leader of a tab: glyphs of one character on a grid that starts at the left edge of
/// the page, one in every cell of it wholly inside the tab. What is laid out first and
/// moved to its place later, such as the content of a table cell, moves the tab over the
/// grid, so the glyphs are made only when they are drawn ([`LeaderItem::glyphs`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LeaderItem {
    /// How the glyphs look, and where the tab starts, on its baseline; no clusters.
    pub(crate) run: GlyphItem,
    /// The width of the tab.
    pub(crate) width: Pt,
    /// The character each glyph stands for: in a symbol font, the code of the leader's.
    pub(crate) character: char,
    pub(crate) glyph: GlyphId,
    /// The glyph of the space drawn beside the leader, where its font has one the PDF can
    /// embed.
    pub(crate) space: Option<GlyphId>,
    /// The width of a cell of the grid, above 0 for a leader that is drawn.
    pub(crate) pitch: f64,
}

impl LeaderItem {
    /// The most glyphs the leader has wherever it stands: `usize::MAX` for a pitch of 0.
    pub(crate) fn most(&self) -> usize {
        ((self.width.0 + 2.0 * EPSILON) / self.pitch).floor() as usize
    }

    /// What the leader draws where it stands now: its glyphs, and before and after them a
    /// space of its font. Word draws a space where the tab starts, when the leader does not
    /// start there, and another where the leader ends, when the text after it does not: they
    /// keep the leader and the text on either side apart as words, however small the gap
    /// (0.15 pt in generated/cv-en-leaders). Where a gap is less than half a step of 1/600 in
    /// there is none, and the two read as one word (E-tab-leader's case 07; #524). Beside a
    /// leader that stands for the codes of a symbol font the spaces stand for that font's
    /// code too, U+F020 (E-tab-leader-no-underscore, cases 01 and 02). Nothing where no cell
    /// of the grid is wholly inside the tab.
    pub(crate) fn runs(&self) -> Vec<GlyphItem> {
        let Some(leader) = self.glyphs() else {
            return Vec::new();
        };
        let (x, start) = (self.run.origin.x.0, leader.origin.x.0);
        let end = start + leader.clusters.len() as f64 * self.pitch;
        let apart = |gap: f64| (gap / WORD_GRID).round() >= 1.0;
        let text = match self.character {
            '\u{F000}'..='\u{F0FF}' => "\u{F020}",
            _ => " ",
        };
        let space = |at: f64| {
            self.space.map(|glyph| GlyphItem {
                origin: Point {
                    x: Pt(at),
                    y: self.run.origin.y,
                },
                clusters: vec![Cluster {
                    text: text.to_owned(),
                    glyphs: vec![DrawnGlyph {
                        glyph,
                        x: Pt(0.0),
                        y: Pt(0.0),
                    }],
                }],
                ..self.run.clone()
            })
        };
        let before = apart(start - x).then(|| space(x)).flatten();
        let after = apart(x + self.width.0 - end).then(|| space(end)).flatten();
        before.into_iter().chain([leader]).chain(after).collect()
    }

    /// The glyphs of the leader where it stands now, or `None` where no cell of the grid is
    /// wholly inside the tab.
    pub(crate) fn glyphs(&self) -> Option<GlyphItem> {
        let x = self.run.origin.x.0;
        // The cells from `first` to before `end`.
        let first = ((x - EPSILON) / self.pitch).ceil();
        let end = ((x + self.width.0 + EPSILON) / self.pitch).floor();
        let count = (end - first) as usize;
        if count == 0 {
            return None;
        }
        // Each glyph stands for the leader's character, as in Word's PDF text, which reads
        // the dots of a dot leader (E-tab-leader's reference); the tab itself has no text.
        let clusters = (0..count)
            .map(|index| Cluster {
                text: self.character.to_string(),
                glyphs: vec![DrawnGlyph {
                    glyph: self.glyph,
                    x: Pt(index as f64 * self.pitch),
                    y: Pt(0.0),
                }],
            })
            .collect();
        Some(GlyphItem {
            origin: Point {
                x: Pt(first * self.pitch),
                y: self.run.origin.y,
            },
            clusters,
            ..self.run.clone()
        })
    }
}

/// Glyphs that stand for some text together.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cluster {
    /// The text the PDF gives for copying and searching: the source text of its
    /// characters, or a tab leader's character; empty when the cluster before it stands
    /// for this one's text too.
    pub(crate) text: String,
    pub(crate) glyphs: Vec<DrawnGlyph>,
}

/// A glyph, from the origin of its run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DrawnGlyph {
    pub(crate) glyph: GlyphId,
    pub(crate) x: Pt,
    /// Up from the baseline.
    pub(crate) y: Pt,
}

/// A straight line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineItem {
    pub(crate) from: Point,
    pub(crate) to: Point,
    pub(crate) width: Pt,
    pub(crate) style: LineStyle,
    pub(crate) color: Color,
    /// Whether it is an underline or a strikethrough: a line of the text, not of a border,
    /// a bar or a shape.
    pub(crate) of_text: bool,
}

/// How a line is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LineStyle {
    Solid,
    /// Dots, dashes and gaps as long as shares of the line's width.
    Dotted,
    Dashed,
    DotDash,
    DotDotDash,
    /// Half-waves twice the line's width long, swinging as far as it is wide.
    Wave,
    /// The dashes of a shape's line, in widths of the line.
    Shape(LineDash),
    /// The dots and dashes of an underline, as long as Word draws them whatever the size,
    /// from the line's start.
    Dashes(UnderlineDashes),
    /// The dots or dashes of a border, as long as Word draws them.
    Border(BorderDashes),
    /// The wave of a wavy underline, of the period Word draws it with whatever the size
    /// and in step with the page's left edge, swinging this far above and below the line.
    Wavy(Pt),
}

/// The dots or dashes of a border: dashes of `dash` and gaps of `gap` in turn, the line starting
/// `phase` into the first dash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BorderDashes {
    pub(crate) dash: Pt,
    pub(crate) gap: Pt,
    pub(crate) phase: Pt,
}

/// The patterns of the dotted and dashed underlines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnderlineDashes {
    /// `dotted` and `dottedHeavy`.
    Dotted,
    /// `dash` and `dashedHeavy`.
    Dash,
    /// `dashLong` and `dashLongHeavy`.
    DashLong,
    /// `dotDash` and `dashDotHeavy`.
    DotDash,
    /// `dotDotDash` and `dashDotDotHeavy`.
    DotDotDash,
}

/// A picture, in a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImageItem {
    pub(crate) image: crate::ir::ImageId,
    /// The top left corner of the box.
    pub(crate) at: Point,
    pub(crate) width: Pt,
    pub(crate) height: Pt,
    pub(crate) crop: Option<Crop>,
    /// The rotation clockwise about the box's centre, in degrees.
    pub(crate) rotation: f64,
    /// Whether the picture is mirrored left to right.
    pub(crate) flip_horizontal: bool,
    /// Whether the picture is mirrored top to bottom.
    pub(crate) flip_vertical: bool,
}

/// The page a paragraph is painted on, which the objects it anchors are positioned on:
/// its size and margins, in points from its top left corner, and whether its number is
/// odd, which decides its inside and outside margins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PageBox {
    pub(crate) width: f64,
    pub(crate) height: f64,
    /// The left, top, right and bottom edges of the area inside the margins its section
    /// sets.
    pub(crate) margins: [f64; 4],
    /// The left and right edges of the column the paragraph is in.
    pub(crate) column: [f64; 2],
    pub(crate) odd: bool,
}

/// A floating object drawn on a page: in front of the text or behind it, its place in the
/// stack of floating objects, the top and bottom of its frame, turned where the object takes
/// the room of its turned frame ([`room_past_frame`]), and what it draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Float {
    pub(crate) behind: bool,
    pub(crate) z_order: u32,
    pub(crate) top: Pt,
    pub(crate) bottom: Pt,
    pub(crate) items: Vec<DisplayItem>,
}

/// Orders the floating objects of a page around `items`, what it draws otherwise: those
/// behind the text first, then `items`, then those in front, each group by its place in
/// the stack, in the order they come in when two share it.
pub(crate) fn stack(items: Vec<DisplayItem>, mut floats: Vec<Float>) -> Vec<DisplayItem> {
    if floats.is_empty() {
        return items;
    }
    floats.sort_by_key(|float| (!float.behind, float.z_order));
    let split = floats.partition_point(|float| float.behind);
    let front = floats.split_off(split);
    let mut out = Vec::with_capacity(items.len() + floats.len() + front.len());
    out.extend(floats.into_iter().flat_map(|float| float.items));
    out.extend(items);
    out.extend(front.into_iter().flat_map(|float| float.items));
    out
}

/// Where `object` goes on `page`: the top left corner of its frame. `anchor` is where the
/// object is anchored: its x in its line, the top and bottom of its line (the paragraph's
/// first on this page from above the space before laid out above it), and the top of its
/// paragraph on this page.
///
/// Across, the references follow ECMA-376 Part 1, ST_RelFromH and ST_AlignH: the inside
/// margin is the left one on odd pages and the right one on even pages; a column is the one
/// the anchor's line is in, also in a section of more than one (`E-columns-objects` case
/// 05). Word's renders confirm the page down and the column across, with a negative offset
/// (`letter-cfpb-validation-notice`), and that the offset positions the frame, not the box
/// its effects reach (the header logo of `report-hhs-usability-test-plan`,
/// `E-anchor-effects` cases 01 and 02), while an alignment positions that box: a picture
/// whose shadow reaches 12 pt past its left side and 6 pt above it, aligned left and top
/// against the margins, has its frame 12 pt right of the left margin and 6 pt below the
/// top one (`E-anchor-effects` case 03); that the box is centred and aligned right and
/// bottom too, against every reference, is a hypothesis, as no reference shows it. A
/// paragraph's top is where the space after of the paragraph above it ends, so above the
/// part of its space before that goes past that space after (#541): Word's renders of
/// `E-textbox-from-paragraph` (DrawingML, 4 pt before) and `E-textbox-vml` (VML, 6 pt
/// before), under paragraphs with no space after, put the frames that much higher than
/// the first line's top, and those of paragraphs with no space before at it; those of
/// `letter-cfpb-validation-notice` and its `-es` twin, 4 pt before under 2 pt after, which
/// make 4 pt between the lines, 2 pt higher. A line is aligned to from its top to its
/// bottom, and a character is a point, which a picture aligned left starts at, one centred
/// is centred on and one aligned right ends at (`E-anchor-paragraph-line` cases 06 to 08,
/// `E-anchor-column-character` cases 03 to 05). A picture aligned against its paragraph
/// has its top at the paragraph's top, centred or aligned bottom as well as aligned top
/// (`E-anchor-paragraph-line` cases 03 to 05, anchored in the first of five lines, which
/// are taller than the picture; `E-anchor-paragraph-align`, anchored in the third and the
/// fifth of five lines, and in a paragraph of one line, shorter than the picture).
///
/// Hypotheses until Word renders the rule documents of #314: down, the inside margin is
/// the top one on odd pages and the bottom one on even pages, as across (ST_RelFromV and
/// ST_AlignV do not say); a paragraph's top is its first line's where the space
/// after of the paragraph above is as large as its own space before, where the top of a
/// page drops its space before, and where contextual spacing leaves it out; below a table
/// or at the top of a page that keeps it, above all its space before; in the later part
/// of a paragraph split over pages, that part's top; the gutter counts into the left
/// margin, and mirrored margins (`w:mirrorMargins`, not laid out yet) do not swap the
/// left and right ones.
///
/// `size` is that of its frame, which for a text box fitted to its text is not the size the
/// document gives it (`ParagraphLayout::frame_size`).
pub(crate) fn float_position(
    document: &Document,
    (object, size): (&AnchoredObject, Size),
    page: &PageBox,
    anchor: (f64, (f64, f64), f64),
) -> (f64, f64) {
    let room = room_past_frame(document, (object.content(), size), object.effect_extent());
    position(
        (object.horizontal(), object.vertical()),
        (size, room),
        page,
        anchor,
    )
}

/// Where a floating object or table of this size goes, as [`float_position`] says.
fn position(
    (horizontal, vertical): (HorizontalAnchor, VerticalAnchor),
    (size, effects): (Size, Insets),
    page: &PageBox,
    (x, (line_top, line_bottom), paragraph_top): (f64, (f64, f64), f64),
) -> (f64, f64) {
    let [left, top, right, bottom] = page.margins;
    let (width, height) = (size.width().0, size.height().0);
    let (start, end) = match horizontal.relative_to() {
        HorizontalReference::Character => (x, x),
        HorizontalReference::Page => (0.0, page.width),
        HorizontalReference::LeftMargin => (0.0, left),
        HorizontalReference::RightMargin => (right, page.width),
        HorizontalReference::InsideMargin if page.odd => (0.0, left),
        HorizontalReference::InsideMargin => (right, page.width),
        HorizontalReference::OutsideMargin if page.odd => (right, page.width),
        HorizontalReference::OutsideMargin => (0.0, left),
        HorizontalReference::Margin => (left, right),
        HorizontalReference::Column => (page.column[0], page.column[1]),
    };
    let across = match horizontal.placement() {
        HorizontalPlacement::Offset(offset) => start + offset.0,
        HorizontalPlacement::Align(align) => {
            let (before, after) = (effects.left().0, effects.right().0);
            match on_page(align, page) {
                AnchorHorizontalAlign::Center => {
                    (start + end - before - width - after) / 2.0 + before
                }
                AnchorHorizontalAlign::Right => end - after - width,
                AnchorHorizontalAlign::Left
                | AnchorHorizontalAlign::Inside
                | AnchorHorizontalAlign::Outside => start + before,
            }
        }
    };
    let (start, end) = match vertical.relative_to() {
        VerticalReference::Page => (0.0, page.height),
        VerticalReference::TopMargin => (0.0, top),
        VerticalReference::BottomMargin => (bottom, page.height),
        VerticalReference::InsideMargin if page.odd => (0.0, top),
        VerticalReference::InsideMargin => (bottom, page.height),
        VerticalReference::OutsideMargin if page.odd => (bottom, page.height),
        VerticalReference::OutsideMargin => (0.0, top),
        VerticalReference::Paragraph => (paragraph_top, paragraph_top),
        VerticalReference::Line => (line_top, line_bottom),
        VerticalReference::Margin => (top, bottom),
    };
    let down = match vertical.placement() {
        VerticalPlacement::Offset(offset) => start + offset.0,
        VerticalPlacement::Align(align) => {
            let align = match align {
                // Word aligns nothing against a paragraph: it takes every alignment there
                // for the top.
                _ if vertical.relative_to() == VerticalReference::Paragraph => {
                    AnchorVerticalAlign::Top
                }
                AnchorVerticalAlign::Inside if page.odd => AnchorVerticalAlign::Top,
                AnchorVerticalAlign::Inside => AnchorVerticalAlign::Bottom,
                AnchorVerticalAlign::Outside if page.odd => AnchorVerticalAlign::Bottom,
                AnchorVerticalAlign::Outside => AnchorVerticalAlign::Top,
                other => other,
            };
            let (above, below) = (effects.top().0, effects.bottom().0);
            match align {
                AnchorVerticalAlign::Center => (start + end - above - height - below) / 2.0 + above,
                AnchorVerticalAlign::Bottom => end - below - height,
                AnchorVerticalAlign::Top
                | AnchorVerticalAlign::Inside
                | AnchorVerticalAlign::Outside => start + above,
            }
        }
    };
    (across, down)
}

/// The side `align` names on `page`: the inner one is the left on odd pages.
fn on_page(align: AnchorHorizontalAlign, page: &PageBox) -> AnchorHorizontalAlign {
    match align {
        AnchorHorizontalAlign::Inside if page.odd => AnchorHorizontalAlign::Left,
        AnchorHorizontalAlign::Inside => AnchorHorizontalAlign::Right,
        AnchorHorizontalAlign::Outside if page.odd => AnchorHorizontalAlign::Right,
        AnchorHorizontalAlign::Outside => AnchorHorizontalAlign::Left,
        other => other,
    }
}

/// Where a floating table goes on `page`: how far right and down from where it is drawn
/// from, its grid and borders reaching from `left` to `right` of there and `height` below
/// it. `paragraph_top` is the top of the paragraph after it, its anchor.
///
/// A table measured from an edge has its text or its edge there, as a table in the text
/// has it at its column's edge, whatever its alignment and indent there say (the latter a
/// hypothesis: no reference has either): Word's renders of `form-gsa-reseller-form` (Word
/// 2007's mode) start its floating table 5.4 pt, a cell margin, left of the margin, those
/// of `form-gsa-pacs-series-form` and of `E-table-float-align` case 01 (Word 2013's mode)
/// have the edge, or the outer edge of the border, on it. One that is centred has its
/// middle between the edges of the page, the margins or the column
/// (`E-table-float-center-margins`). One at the right has the right outer edge of its
/// border there in Word 2013's mode, and in earlier modes, where the text of the first
/// cell stands that far from the edge it is measured from, as far past it: a cell margin,
/// or half the border where that is wider. In those modes the text of the first cell is
/// kept on the page, its border and margin not (the Word sweep, floating tables, rules of
/// section a). Down, the outer edge of its top border, or of its bottom border where it
/// is at the bottom, is at the position (`E-table-float-align`).
///
/// A table that would end below the page is moved up to end at the page's bottom, though
/// not above its top: the footer tables of the documents `contract-hhs-sow-usability-testing`,
/// `report-hhs-usability-test-plan` and `-report`, 45.95 pt tall and written 747.15 pt from
/// the top of a page of 792 pt, stand 1.1 pt higher.
pub(crate) fn table_position(
    table: &TablePosition,
    page: &PageBox,
    (left, right, height): (f64, f64, f64),
    paragraph_top: f64,
) -> (f64, f64) {
    let size = Size::new(Pt((right - left).max(0.0)), Pt(height));
    let (x, y) = position(
        (table.horizontal(), table.vertical()),
        (size, Insets::default()),
        page,
        (
            page.margins[0],
            (paragraph_top, paragraph_top),
            paragraph_top,
        ),
    );
    // How far the outer edge of the table is left of what a position places: nothing from
    // Word 2013's mode on, a cell margin before.
    let pulled = (-left).max(0.0);
    let x = match table.horizontal().placement() {
        HorizontalPlacement::Offset(_) => x,
        HorizontalPlacement::Align(align) => match on_page(align, page) {
            AnchorHorizontalAlign::Left => x,
            AnchorHorizontalAlign::Right => x - left + pulled,
            _ => x - left,
        },
    };
    // A table that fits the page is kept on it, as Word keeps floating objects there (a
    // hypothesis until a Word render of a table past an edge of its page); a taller one
    // ends at the page's bottom at most.
    let x = if right - left <= page.width {
        x.min(page.width - right).max((-left).min(0.0))
    } else {
        x
    };
    let y = if height <= page.height {
        y.min(page.height - height).max(0.0)
    } else {
        y.min(0.0)
    };
    (x, y)
}

/// Where the object anchored by piece `index` of `pieces`, the pieces of its line, is
/// anchored across, which an object positioned from its character is placed from, from the
/// start edge of the column: at the left edge of the one character right before the
/// anchor, whatever that character is, as Word's references show it. A letter
/// (`E-anchor-character-letter` cases 01 to 04, offset 0 and aligned left, centred and
/// right), a space (case 05, and `E-anchor-column-character` cases 01 to 05) or the second
/// of two spaces (case 06). An anchor with no character before it in its paragraph is at its
/// own place (case 07); that one with none before it on a later line is so too, and that a
/// list label and its tab or space, which are no text of the paragraph, are no characters
/// before it, are hypotheses until a Word render.
///
/// An anchor with a line break right after it is at its own place, at the end of the text
/// before it: Word's reference of `E-vml-anchor-relative` (case 02) counts from the end
/// of the letter before. That reference holds a VML picture and the others DrawingML ones,
/// so it is a hypothesis that what follows the anchor decides it, not the kind of picture;
/// so is that the end of the paragraph or of a wrapped line does not count as a break
/// does. Hypotheses too, as no reference shows them: a tab, an inline object or a
/// ligature before the anchor is one character; other anchors between are passed over.
///
/// `before_break` is the first piece of the line from which only pieces of no width come
/// before a line break ([`first_before_break`]). `previous` is the piece of the anchor
/// before this one on the line and where it is anchored, which this one shares when only
/// pieces of no width come between them: so the pieces of a line are looked at once
/// whatever number of anchors it holds.
fn anchor_x(
    itemized: &Itemized,
    pieces: &[Piece],
    index: usize,
    before_break: Option<usize>,
    previous: Option<(usize, f64)>,
) -> f64 {
    let Some(anchor) = pieces.get(index) else {
        return 0.0;
    };
    if before_break.is_some_and(|first| index >= first) {
        return anchor.x.0;
    }
    let label = itemized.label.map_or(0, |label| label.with_suffix);
    let before = pieces.get(..index).unwrap_or(&[]);
    for (at, piece) in before.iter().enumerate().rev() {
        if let Some((_, anchored)) = previous.filter(|&(previous, _)| previous == at) {
            return anchored;
        }
        match &piece.kind {
            PieceKind::Text { item, .. } | PieceKind::Tab { item, .. } if *item < label => break,
            PieceKind::Object { height: None, .. } if piece.width.0 == 0.0 => {}
            PieceKind::Text { .. } => {
                // The glyphs of the last cluster are the character before the anchor.
                let glyphs = piece.glyphs(itemized);
                if let Some(last) = glyphs.last() {
                    return glyphs
                        .iter()
                        .find(|glyph| glyph.cluster == last.cluster)
                        .map_or(last.x.0, |glyph| glyph.x.0);
                }
            }
            _ => return piece.x.0,
        }
    }
    anchor.x.0
}

/// The first of the pieces of no width that come right before the line break of a line,
/// or the break itself where none does; `None` for a line with no break.
fn first_before_break(pieces: &[Piece]) -> Option<usize> {
    let at = pieces
        .iter()
        .rposition(|piece| matches!(piece.kind, PieceKind::Break { .. }))?;
    let before = pieces.get(..at).unwrap_or(&[]);
    let anchors = before
        .iter()
        .rev()
        .take_while(|piece| {
            matches!(piece.kind, PieceKind::Object { height: None, .. }) && piece.width.0 == 0.0
        })
        .count();
    Some(at - anchors)
}

/// The fill of the space between a shaded paragraph and the shaded one above it
/// ([`Painting::paint_shading`]).
pub(crate) struct Gap {
    item: DisplayItem,
    /// The colour of the upper paragraph's fill.
    under: Color,
}

/// That fill, and which of the items drawn it goes before.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedGap {
    pub(crate) before: usize,
    pub(crate) item: DisplayItem,
}

impl Gap {
    /// Where the fill goes among `items`, those `above` of which are what is drawn up to the
    /// end of the upper paragraph: behind all that this one draws, so before its own fill,
    /// the last of its width and colour, which it draws first. At the end of those where they
    /// hold none.
    pub(crate) fn place(self, items: &[DisplayItem], above: Range<usize>) -> PlacedGap {
        let (x, width) = match &self.item {
            DisplayItem::Rect { at, width, .. } => (at.x, *width),
            _ => (Pt(0.0), Pt(0.0)),
        };
        let drawn = items.get(above.clone()).unwrap_or(&[]);
        let upper = drawn.iter().rposition(|item| {
            matches!(item, DisplayItem::Rect { at, width: other, color, .. }
                if at.x == x && *other == width && *color == self.under)
        });
        PlacedGap {
            before: upper.map_or(above.end, |upper| above.start + upper),
            item: self.item,
        }
    }

    /// Puts the fill into `items` at its [place](Self::place).
    pub(crate) fn lay(self, items: &mut Vec<DisplayItem>, above: Range<usize>) {
        self.place(items, above).lay(items);
    }
}

impl PlacedGap {
    /// Puts the fill into `items`, those its place was found among.
    pub(crate) fn lay(self, items: &mut Vec<DisplayItem>) {
        items.insert(self.before.min(items.len()), self.item);
    }
}

/// How a tab's leader is drawn: the family it asks for, its style, the size it is
/// drawn at, its character scale and its colour.
#[derive(Clone, Copy)]
struct Look<'a> {
    family: &'a str,
    bold: bool,
    italic: bool,
    size: Pt,
    scale: f64,
    color: Color,
}

/// The leader glyphs a layout run may still draw, [`MAX_RUN_LEADER_GLYPHS`] at first.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LeaderBudget {
    left: usize,
}

impl Default for LeaderBudget {
    fn default() -> Self {
        Self {
            left: MAX_RUN_LEADER_GLYPHS,
        }
    }
}

/// The tables that find the source text of the drawn bytes of a run whose drawn and
/// source characters correspond one to one: the number of characters before each byte of
/// its drawn text, and where each character of its source starts. Made once for a run
/// and kept for the pieces of it that follow, on the lines after.
#[derive(Debug, Default)]
struct SourceTables {
    /// The item of the run they are for.
    item: Option<usize>,
    chars_before: Vec<usize>,
    source_offsets: Vec<usize>,
}

impl SourceTables {
    /// The tables of `run`, item `item` of `itemized`, made unless they are at hand.
    fn of(&mut self, item: usize, itemized: &Itemized, run: &TextRun) -> &Self {
        if self.item != Some(item) {
            let drawn = itemized.text.get(run.range.clone()).unwrap_or("");
            let source = itemized.source.get(run.source.clone()).unwrap_or("");
            self.chars_before.clear();
            self.chars_before.reserve(drawn.len() + 1);
            let mut count = 0;
            for (offset, _) in drawn.char_indices() {
                self.chars_before.resize(offset + 1, count);
                count += 1;
            }
            self.chars_before.resize(drawn.len() + 1, count);
            self.source_offsets.clear();
            self.source_offsets
                .extend(source.char_indices().map(|(offset, _)| offset));
            self.source_offsets.push(source.len());
            self.item = Some(item);
        }
        self
    }

    /// The source text of the drawn bytes `drawn` of `run`.
    fn source_of(&self, itemized: &Itemized, run: &TextRun, drawn: Range<usize>) -> String {
        let char_at = |byte: usize| {
            byte.checked_sub(run.range.start)
                .and_then(|offset| self.chars_before.get(offset))
                .copied()
        };
        let (Some(from), Some(to)) = (char_at(drawn.start), char_at(drawn.end)) else {
            return String::new();
        };
        let (Some(&start), Some(&end)) =
            (self.source_offsets.get(from), self.source_offsets.get(to))
        else {
            return String::new();
        };
        let source = itemized.source.get(run.source.clone()).unwrap_or("");
        source.get(start..end).unwrap_or("").to_owned()
    }
}

/// What the display list of a paragraph is made from.
pub(crate) struct Painting<'a, 'f, 'b> {
    pub(crate) document: &'a Document,
    pub(crate) paragraph: &'a Paragraph,
    pub(crate) layout: &'a ParagraphLayout,
    pub(crate) fonts: &'f mut Fonts<'b>,
    pub(crate) location: &'a Location,
    /// What is behind the paragraph, such as a table cell's shading, which decides the
    /// automatic text colour; `None` for the page.
    pub(crate) background: Option<Color>,
    /// The leader glyphs the layout run may still draw.
    pub(crate) leaders: &'a mut LeaderBudget,
    /// The page the paragraph is painted on; `None` where floating objects are not
    /// positioned, which are then not drawn.
    pub(crate) page: Option<PageBox>,
    /// The floating objects the painted lines anchor, for the page to stack.
    pub(crate) floats: Vec<Float>,
    /// What the floating objects the painted lines anchor keep the body's text out of,
    /// where the paragraph is the body's, and the outline points the page has left for
    /// them (`wrap::MAX_PAGE_OUTLINE_POINTS`); `None` elsewhere, where text does not wrap
    /// around them, which is reported.
    pub(crate) exclusions: Option<(Vec<Exclusion>, usize)>,
    /// How far bar tabs reach above the first line painted and below the last: through
    /// the paragraph's space before and after, as far as its page lays them out.
    pub(crate) bar_reach: (f64, f64),
}

impl Painting<'_, '_, '_> {
    /// Adds to `out` what `lines` of the paragraph draw, the first of them with its top
    /// at `origin.y`, in a column whose start edge is at `origin.x`: shading and
    /// highlighting first, then the glyphs, the lines and the pictures. The paragraph's
    /// top, which the floating objects it anchors are positioned from, is that of the
    /// first of `lines`.
    pub(crate) fn paint(&mut self, lines: Range<usize>, origin: Point, out: &mut Vec<DisplayItem>) {
        self.paint_with_space_before(lines, origin, 0.0, out);
    }

    /// As [`paint`](Self::paint), where `space_before` of the paragraph's space before is
    /// laid out above the first of `lines`: the paragraph's top, which the floating
    /// objects it anchors are positioned from, is that far above `origin.y`.
    pub(crate) fn paint_with_space_before(
        &mut self,
        lines: Range<usize>,
        origin: Point,
        space_before: f64,
        out: &mut Vec<DisplayItem>,
    ) {
        let paragraph_top = origin.y.0 - space_before;
        // An object of the first of `lines` raised by the space laid out above it is drawn
        // that much higher.
        let mut raise = space_before;
        let mut behind = Vec::new();
        let mut front = Vec::new();
        let mut top = origin.y.0;
        let itemized = &self.layout.itemized;
        crate::links::paint(
            itemized,
            &self.layout.lines,
            lines.clone(),
            (origin, space_before),
            &mut front,
        );
        let lines = self.layout.lines.get(lines).unwrap_or(&[]);
        self.bars(lines, origin, &mut front);
        let mut tables = SourceTables::default();
        // Also one of 0 or less, laid out as single lines, whose box is the whole line too.
        let exact = matches!(
            self.paragraph.props().spacing().line(),
            LineSpacing::Exact(_)
        );
        // Word underlines the spaces at the end of a line only with this legacy option.
        let trailing = self
            .document
            .settings()
            .has_compat_flag(&CompatFlag::UlTrailSpace);
        for line in lines {
            top += line.above.0;
            let baseline = top + line.baseline.0;
            // The box of a highlight or run shading on the line ([`background_of`]).
            let bounds = if exact {
                (top, top + line.height.0)
            } else {
                (
                    (baseline - line.natural_top.0).max(top),
                    (baseline + line.descent.0).min(top + line.height.0),
                )
            };
            // The last anchor of the line and where it is anchored across ([`anchor_x`]).
            let mut anchored = None;
            let before_break = first_before_break(&line.pieces);
            let joined = self.joined_underlines(&line.pieces);
            for (index, piece) in line.pieces.iter().enumerate() {
                let x = origin.x.0 + piece.x.0;
                let joins = joined.get(index).copied().unwrap_or(false);
                match &piece.kind {
                    PieceKind::Text { item, .. } | PieceKind::Hyphen { item, .. } => {
                        let Some(Item::Text(run)) = itemized.items.get(*item) else {
                            continue;
                        };
                        let style = self
                            .document
                            .run_style(run.style)
                            .cloned()
                            .unwrap_or_default();
                        // Spaces that hang past the end of the line have no box: like
                        // their underline, it would reach into the margin.
                        let width = if piece.hanging { Pt(0.0) } else { piece.width };
                        let background =
                            self.background_of(&style, &mut behind, (x, width), bounds);
                        let color = text_color(style.color(), background);
                        let placed = (piece, x, baseline);
                        if let Some(glyphs) =
                            self.glyphs((*item, run), &style, placed, color, &mut tables)
                        {
                            front.push(DisplayItem::Glyphs(glyphs));
                        }
                        // Spaces that hang past the end of the line are not underlined
                        // (Word's default, without `ulTrailSpace`).
                        if !piece.hanging || trailing {
                            let words_only = style
                                .underline()
                                .is_some_and(|underline| underline.kind() == UnderlineKind::Words);
                            self.decorate(
                                (joins, run),
                                &style,
                                piece,
                                x,
                                baseline,
                                color,
                                words_only,
                                &mut front,
                            );
                        }
                    }
                    PieceKind::Tab { item, leader } => {
                        let width = if piece.hanging { Pt(0.0) } else { piece.width };
                        let layers = (&mut behind, &mut front);
                        let tab = (*item, joins);
                        self.tab(tab, *leader, (x, width), baseline, bounds, layers);
                    }
                    PieceKind::Object {
                        item,
                        height: Some(height),
                    } => self.object(*item, x, baseline - height.0, raise, &mut front),
                    PieceKind::Object { item, height: None } => match itemized.items.get(*item) {
                        Some(Item::Separator(..)) => {
                            self.separator(*item, (x, piece.width), baseline, &mut front);
                        }
                        Some(Item::Anchored(_)) => {
                            // The first line's box reaches up through the space before laid
                            // out above it: Word measures a picture positioned from the line
                            // of a paragraph's first line from the paragraph's top, level
                            // with one positioned from the paragraph (`E-anchor-paragraph-line`
                            // case 09, 24 pt before; `E-anchor-paragraph-header-note` cases
                            // 01 and 02, 12 pt before in a header and in a footnote), and one
                            // from a later line from that line's top (cases 02 and 10 of the
                            // first). Hypotheses, as no reference shows them: a picture
                            // centred on the first line or aligned to its bottom is aligned
                            // within that box, and the box of a first line moved below a
                            // floating object reaches up from the line's top.
                            let line_box = (top - raise, top + line.height.0);
                            let across =
                                anchor_x(itemized, &line.pieces, index, before_break, anchored);
                            anchored = Some((index, across));
                            self.float(*item, (origin.x.0 + across, line_box, paragraph_top));
                        }
                        _ => {}
                    },
                    PieceKind::Break { .. } => {}
                }
            }
            top += line.height.0;
            raise = 0.0;
        }
        out.extend(behind);
        out.extend(front);
    }

    /// The paragraph's shading behind `lines` of it, the first with its top at
    /// `origin.y`, in a column whose start edge is at `origin.x`: from
    /// [`SHADING_OUTSET`] before its start indent, or its first line's where that hangs
    /// further out, to as far past its end indent, over the lines only, as Word's
    /// reference of `E-para-shading.docx` shows it. Where the paragraph has borders, the fill
    /// reaches them: up and down through the space of the `top` and `bottom` borders it
    /// draws, and out through the space of its side borders, as Word's references of
    /// `E-para-shading-borders` and `-sides` show (#597).
    ///
    /// `joined` is the paragraph above, where the lines start this one below it in the same
    /// story, and the space laid out between the two: Word fills that space where both are
    /// shaded and share one box ([`same_border_box`]), and leaves it white where their
    /// indents differ (`E-paragraph-units` cases 04 to 08). It takes the colour of the
    /// paragraph whose space it is, the upper one's where both ask for the same
    /// (`E-autospacing`, `E-autospacing-nohtml`; #823). Hypotheses until a Word render: the
    /// lower one's where its space before is the larger of two that are not 0; that borders
    /// that differ leave the space white; and the same in table cells, notes, text boxes,
    /// headers and footers; and that
    /// a difference in the first-line indent alone leaves it white too, as the references
    /// show differing start indents only.
    ///
    /// The fill of that space lies behind what the paragraph above draws there, such as
    /// its bar tabs and the descenders that reach below a line of exact height, so it is
    /// returned, for the caller to put behind what it has of that paragraph ([`Gap::lay`]).
    #[must_use]
    pub(crate) fn paint_shading(
        &mut self,
        lines: Range<usize>,
        origin: Point,
        (top, bottom): (Option<Border>, Option<Border>),
        joined: Option<(&ParagraphProps, f64)>,
        out: &mut Vec<DisplayItem>,
    ) -> Option<Gap> {
        let props = self.paragraph.props();
        let shading = props.shading()?;
        let color = self.shading_color(&shading)?;
        let space =
            |border: Option<Border>| border.map_or(0.0, |border| border_measure(border.space().0));
        let borders = props.borders();
        // The fill reaches the side borders where the paragraph has both, as Word's
        // references show it for a box border and for left and right borders; beside a left
        // border alone it keeps its extent without borders (`E-para-shading-borders` case
        // 03, `E-para-shading-borders-sides` case 01, #597). A right border alone as a left
        // one: a hypothesis until a Word render.
        let (start_space, end_space) = match (borders.start(), borders.end()) {
            (Some(start), Some(end)) => (space(Some(start)), space(Some(end))),
            _ => (0.0, 0.0),
        };
        let indent = props.indent();
        let start = indent
            .start()
            .0
            .min(indent.start().0 + indent.first_line().0)
            - SHADING_OUTSET
            - start_space;
        let end = self.layout.width.0 - indent.end().0 + SHADING_OUTSET + end_space;
        // The room above a line that a floating object takes is shaded too: a hypothesis
        // until a Word render.
        let lines_height: f64 = self
            .layout
            .lines
            .get(lines)
            .unwrap_or(&[])
            .iter()
            .map(crate::lines::Line::advance)
            .sum();
        let (above, below) = (space(top), space(bottom));
        if end <= start || lines_height <= 0.0 {
            return None;
        }
        let joined = joined.filter(|(upper, gap)| *gap > 0.0 && same_border_box(upper, props));
        // What the upper paragraph's shading leaves out is reported with that paragraph.
        let joined = joined.and_then(|(upper, gap)| {
            let under = upper.shading().as_ref().and_then(tint)?;
            let after = own_space_after(self.document, upper, Some(props));
            let before = own_space_before(self.document, props, Some(upper));
            Some(Gap {
                item: DisplayItem::Rect {
                    at: Point {
                        x: Pt(origin.x.0 + start),
                        y: Pt(origin.y.0 - above - gap),
                    },
                    width: Pt(end - start),
                    height: Pt(gap),
                    color: if before.0 > after.0 { color } else { under },
                },
                under,
            })
        });
        let height = above + lines_height + below;
        out.push(DisplayItem::Rect {
            at: Point {
                x: Pt(origin.x.0 + start),
                y: Pt(origin.y.0 - above),
            },
            width: Pt(end - start),
            height: Pt(height),
            color,
        });
        joined
    }

    /// The paragraph's borders around `lines` of it, the first with its top at `origin.y`,
    /// in a column whose start edge is at `origin.x`, across the shading's box: those `borders`
    /// gives above and below the lines, which are none where the lines are not its first or
    /// last, or where the paragraph above draws the one between the two; and the side borders
    /// beside the lines, the room of those two and `joined` above them, the space between it
    /// and the paragraph above in the same box. The top and bottom borders reach the outer
    /// edges of the side borders, which close the corners, as Word's references of
    /// `E-para-shading-borders` and `-sides` show for borders of one line. Those of several
    /// lines are nested frames, as Word draws them around the cells of a table
    /// (`E-table-border-strokes`): the outermost lines meet at the corner, so do the innermost
    /// ones and those in the middle ([`nest`]), and the border between two paragraphs of a box
    /// closes the inner frame of each. A hypothesis, as no reference has a corner of such
    /// borders around a paragraph: `E-para-border-strokes`, which Word has not rendered yet,
    /// asks for those of `triple` and of thin and thick lines with small gaps, and no document
    /// for that of `double` (#1009). Where the page or the column ends between two paragraphs
    /// of a box, all the lines of the border between them reach from the outer edge of one side
    /// border to that of the other, and all those of the side borders down to its end: what
    /// Word draws there is not known (#1009). Word draws single, thick and double borders as
    /// filled rectangles of their width as it lays them out ([`border_measure`];
    /// `E-cut-lines-text`), and so are the other borders whose lines are known drawn
    /// ([`border_strokes`]); dotted ones and dashed ones of 0.5 pt are drawn with Word's dots
    /// and dashes ([`borders::dashes`]), the other styles as a line of their kind and reported
    /// (#1029).
    pub(crate) fn paint_borders(
        &mut self,
        lines: Range<usize>,
        origin: Point,
        (borders, joined): (&BoxBorders, f64),
        out: &mut Vec<DisplayItem>,
    ) {
        let props = self.paragraph.props();
        let (first, last) = (props.borders().start(), props.borders().end());
        let indent = props.indent();
        let start = origin.x.0
            + indent
                .start()
                .0
                .min(indent.start().0 + indent.first_line().0)
            - SHADING_OUTSET;
        let end = origin.x.0 + self.layout.width.0 - indent.end().0 + SHADING_OUTSET;
        let height: f64 = self
            .layout
            .lines
            .get(lines)
            .unwrap_or(&[])
            .iter()
            .map(crate::lines::Line::advance)
            .sum();
        let (above, below) = borders.rooms();
        let (box_top, box_bottom) = (origin.y.0 - above, origin.y.0 + height + below);
        // Each side border reaches out from the box by its room.
        let reach = |border: Option<Border>| border.map_or(0.0, border_room);
        let span = (start - reach(first), end + reach(last));
        let beside = (nest(first, Side::First), nest(last, Side::Last));
        if let Some(border) = borders.top {
            self.band(&border, (Side::First, box_top), (span, beside), out);
        }
        let closing = match (borders.shares_below, borders.ends_page) {
            (true, true) => Side::PageEnd,
            (true, false) => Side::Between,
            (false, _) => Side::Last,
        };
        if let Some(border) = borders.bottom {
            let y = origin.y.0 + height + border_measure(border.space().0);
            self.band(&border, (closing, y), (span, beside), out);
        }
        let sides = (box_top - joined, box_bottom);
        let across = (
            nest(borders.top, Side::First),
            nest(borders.bottom, closing),
        );
        if let Some(border) = first {
            self.side(&border, (Side::First, span.0), (sides, across), out);
        }
        if let Some(border) = last {
            let x = end + border_measure(border.space().0);
            self.side(&border, (Side::Last, x), (sides, across), out);
        }
    }

    /// One border across, `side` of its box, with its top at `y`: from `span.0` to `span.1`,
    /// each line as far in from there as `beside` says for the borders down it meets.
    fn band(
        &mut self,
        border: &Border,
        (side, y): (Side, f64),
        (span, beside): ((f64, f64), (Nest, Nest)),
        out: &mut Vec<DisplayItem>,
    ) {
        let known = self.known_strokes(border);
        for (stroke, place) in side.places(&border_strokes(border)) {
            let (from, to) = (span.0 + beside.0.at(place), span.1 - beside.1.at(place));
            if known {
                let size = (to - from, stroke.width);
                out.extend(border_rect(border, (from, y + stroke.at), size));
            } else {
                let middle = y + stroke.at + stroke.width / 2.0;
                plain_line(border, stroke.width, (from, middle), (to, middle), out);
            }
        }
    }

    /// One border down, `side` of its box, with its left edge at `x`: from `span.0` to
    /// `span.1`, each line as far in from there as `across` says for the borders it meets.
    fn side(
        &mut self,
        border: &Border,
        (side, x): (Side, f64),
        (span, across): ((f64, f64), (Nest, Nest)),
        out: &mut Vec<DisplayItem>,
    ) {
        let known = self.known_strokes(border);
        for (stroke, place) in side.places(&border_strokes(border)) {
            let (from, to) = (span.0 + across.0.at(place), span.1 - across.1.at(place));
            if known {
                let size = (stroke.width, to - from);
                out.extend(border_rect(border, (x + stroke.at, from), size));
            } else {
                let middle = x + stroke.at + stroke.width / 2.0;
                plain_line(border, stroke.width, (middle, from), (middle, to), out);
            }
        }
    }

    /// Whether [`border_strokes`] gives the lines of `border` as Word draws them: those of a
    /// single and a thick border and of the borders of several lines it has. Any other style is
    /// drawn as a plain line of its kind, which this reports, once, but for one of dots or
    /// dashes as Word draws them ([`borders::dashes`]).
    fn known_strokes(&mut self, border: &Border) -> bool {
        let plain = matches!(border.style(), BorderStyle::Single | BorderStyle::Thick);
        if plain || border_strokes(border).several() {
            return true;
        }
        if borders::dashes(border.style(), border_measure(border.width().0)).is_some() {
            return false;
        }
        self.fonts.report_once(
            ReportKind::FeatureUnsupported,
            self.location,
            "paragraph borders are not drawn yet in styles other than single, thick, double, \
             triple, dotted, dashed half a point wide and those of thin and thick lines with \
             small gaps: such a border is drawn as a plain line of its kind"
                .to_owned(),
        );
        false
    }

    /// The background of a piece of text or a tab in `style`, `span` its start and width: the
    /// run's highlight or shading, whose rectangle goes to `behind`, else the paragraph's
    /// shading, else what is behind the paragraph.
    ///
    /// The rectangle runs from `bounds.0` to `bounds.1` down the page: over the line as far
    /// as what it holds reaches, whatever the size and the position of the run, without the
    /// room line spacing adds. On a line of exact height it is the whole line, whether that
    /// is higher or lower than the text (`E-highlight-tall` case 04, exactly 24 pt under
    /// 11 pt text; `E-highlight`, a line lower than its text); that run shading does as the
    /// highlight does there is a hypothesis until a Word render. Word's reference of
    /// `E-highlight-spacing` shows it for lines 1.15, 1.5 and 2 lines and at least 24 pt
    /// high (cases 01 to 08), for a 6 pt run among 11 pt ones and an 11 pt run beside one of
    /// 20 pt (09 to 12), beside a 20 pt paragraph mark, which counts in no line of text (13
    /// and 14), for lowered text and text beside a raised run (21 to 24), and
    /// `E-highlight` for an exact height (#309, #346, #818). That an inline picture taller
    /// than the text makes the box as tall as itself is a hypothesis until a Word render.
    fn background_of(
        &mut self,
        style: &RunStyle,
        behind: &mut Vec<DisplayItem>,
        (x, width): (f64, Pt),
        bounds: (f64, f64),
    ) -> Option<Color> {
        let shading = style
            .shading()
            .and_then(|shading| self.shading_color(&shading));
        // A highlight hides the run's shading, which is then not painted at all.
        let own = style.highlight().or(shading);
        if let Some(color) = own {
            let (top, bottom) = bounds;
            if width.0 > 0.0 && bottom > top {
                behind.push(DisplayItem::Rect {
                    at: Point {
                        x: Pt(x),
                        y: Pt(top),
                    },
                    width,
                    height: Pt(bottom - top),
                    color,
                });
            }
            return Some(color);
        }
        self.paragraph_background()
    }

    /// What is behind the paragraph's text where no run has a box of its own: its
    /// shading, else what is behind the paragraph.
    fn paragraph_background(&mut self) -> Option<Color> {
        let paragraph = self
            .paragraph
            .props()
            .shading()
            .and_then(|shading| self.shading_color(&shading));
        paragraph.or(self.background)
    }

    /// The bar tabs of the paragraph, each a vertical line through `lines`, the first of
    /// them with its top at `origin.y`, [`BAR_TAB_WIDTH`] wide: from the top of the first
    /// line to the bottom of the last, and through the paragraph's space before and after
    /// as far as [`Painting::bar_reach`] says, as Word's reference of `E-bar-tab.docx`
    /// shows (case 04, 12 pt before and after, unbroken). In the automatic colour: on the
    /// paragraph's shading over its lines, and on what is behind the paragraph over its
    /// spacing, which the shading does not cover; a hypothesis, since the reference shades
    /// it 404040, on which that colour is black anyway.
    fn bars(&mut self, lines: &[crate::lines::Line], origin: Point, out: &mut Vec<DisplayItem>) {
        let mut bars: Vec<f64> = self
            .paragraph
            .props()
            .tabs()
            .iter()
            .filter(|stop| stop.kind() == TabKind::Bar)
            .map(|stop| stop.position().0)
            .collect();
        if bars.is_empty() || lines.is_empty() {
            return;
        }
        bars.sort_by(f64::total_cmp);
        bars.dedup();
        if bars.len() > MAX_BAR_TABS {
            bars.truncate(MAX_BAR_TABS);
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                self.location,
                format!("only the first {MAX_BAR_TABS} bar tabs of a paragraph are drawn"),
            );
        }
        // Through the room above a line that a floating object takes too: a hypothesis
        // until a Word render.
        let height: f64 = lines.iter().map(crate::lines::Line::advance).sum();
        // The paragraph's shading covers its lines only (`E-para-shading.docx`), so over
        // its spacing a bar takes the colour on what is behind the paragraph.
        let on_lines = text_color(ColorValue::Auto, self.paragraph_background());
        let on_space = text_color(ColorValue::Auto, self.background);
        let (above, below) = self.bar_reach;
        let (top, bottom) = (origin.y.0, origin.y.0 + height);
        let segments = if on_lines == on_space {
            vec![(top - above, bottom + below, on_lines)]
        } else {
            vec![
                (top - above, top, on_space),
                (top, bottom, on_lines),
                (bottom, bottom + below, on_space),
            ]
        };
        for bar in bars {
            let x = Pt(origin.x.0 + bar);
            for &(from, to, color) in &segments {
                if to > from {
                    out.push(DisplayItem::Line(LineItem {
                        from: Point { x, y: Pt(from) },
                        to: Point { x, y: Pt(to) },
                        width: BAR_TAB_WIDTH,
                        style: LineStyle::Solid,
                        color,
                        of_text: false,
                    }));
                }
            }
        }
    }

    /// The colour a shading fills with: see [`fill_color`].
    fn shading_color(&mut self, shading: &Shading) -> Option<Color> {
        fill_color(shading, self.fonts, self.location)
    }

    /// The glyph run of a piece of text.
    fn glyphs(
        &mut self,
        (item, run): (usize, &TextRun),
        style: &RunStyle,
        (piece, x, baseline): (&Piece, f64, f64),
        color: Color,
        tables: &mut SourceTables,
    ) -> Option<GlyphItem> {
        let face = run.face?;
        let placed = piece.glyphs(&self.layout.itemized);
        if placed.is_empty() {
            return None;
        }
        let loaded = self.fonts.face(face)?;
        let rise = rise(run, style, Some(&loaded));
        let origin = Point {
            x: Pt(x),
            y: Pt(baseline - rise),
        };
        let itemized = &self.layout.itemized;
        let clusters = if run.sources.is_empty() {
            let tables = tables.of(item, itemized, run);
            clusters(itemized, run, &placed, piece, Some(tables))
        } else {
            clusters(itemized, run, &placed, piece, None)
        };
        if clusters.is_empty() {
            return None;
        }
        Some(GlyphItem {
            face,
            size: run.size,
            color,
            h_scale: run.h_scale(Some(style), &loaded),
            synthetic_bold: run.synthetic_bold,
            synthetic_italic: run.synthetic_italic,
            typographic_ascent: run.typographic_ascent,
            origin,
            clusters: clusters
                .into_iter()
                .map(|(text, glyphs)| Cluster {
                    text,
                    glyphs: glyphs
                        .into_iter()
                        .map(|glyph| DrawnGlyph {
                            glyph: glyph.glyph,
                            x: Pt(glyph.x.0 - piece.x.0),
                            y: glyph.y,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// The underline and strikethrough of a piece of text. An underline of words only
    /// leaves out the spaces; the hyphen drawn at a soft hyphen is part of its word.
    #[allow(clippy::too_many_arguments)] // reason: the piece's place and look, computed once by the caller
    fn decorate(
        &mut self,
        (joins, run): (bool, &TextRun),
        style: &RunStyle,
        piece: &Piece,
        x: f64,
        baseline: f64,
        color: Color,
        words_only: bool,
        out: &mut Vec<DisplayItem>,
    ) {
        let Some(face) = run.face.and_then(|id| self.fonts.face(id)) else {
            return;
        };
        let raised = baseline - rise(run, style, Some(&face));
        // The underline at the run's formatted size, on its baseline moved by its own
        // position only, but for a superscript or subscript that it underlines with no
        // text on the baseline (`Painting::underline_place`); the strikethrough with the
        // text as drawn.
        let underline_at = self.underline_place(
            joins,
            style,
            (run.formatted_size, run.size),
            (baseline, raised),
        );
        let baseline = raised;
        // The piece's glyphs are placed from the column's start edge, `x` from the page's.
        let to_page = x - piece.x.0;
        let hyphen = matches!(piece.kind, PieceKind::Hyphen { .. });
        let spans: Vec<(f64, f64)> = if words_only && !hyphen {
            word_spans(&self.layout.itemized, &piece.glyphs(&self.layout.itemized))
                .into_iter()
                .map(|(start, end)| (start + to_page, end + to_page))
                .collect()
        } else {
            vec![(x, x + piece.width.0)]
        };
        let full = (x, x + piece.width.0);
        decorations(
            face.face(),
            ((run.size, baseline), underline_at),
            style,
            (&spans, full),
            color,
            out,
        );
    }
}

impl Painting<'_, '_, '_> {
    /// Where the underline of a piece in `style` goes, at which size: `sizes` its formatted
    /// and drawn sizes, `baselines` the line's baseline and the one its text is drawn on,
    /// and `joins` whether it is in a stretch of underlined text that holds text on the
    /// baseline ([`joined_underlines`](Self::joined_underlines)). Word draws one line along
    /// such a stretch: under "1st", "1" and the superscript "st" both underlined, at the
    /// formatted size on the line's baseline (`E-underline`, #309), moved by the run's
    /// `w:position`, a hypothesis until a Word render. A superscript underlined in a
    /// stretch with no text on the baseline keeps its
    /// own line, under the text as it is drawn, raised (`E-underline-24`, case 19, #769);
    /// a subscript, lowered, as a hypothesis until a Word render.
    fn underline_place(
        &self,
        joins: bool,
        style: &RunStyle,
        (formatted, drawn): (Pt, Pt),
        (baseline, raised): (f64, f64),
    ) -> (Pt, f64) {
        if style.vertical() != VerticalPosition::Baseline && !joins {
            (drawn, raised)
        } else {
            (formatted, baseline - style.position().0)
        }
    }

    /// Which of `pieces`, a line's, are in a stretch of underlined text that holds text on
    /// the baseline, neither a superscript nor a subscript: a stretch is underlined text,
    /// hyphens and tabs one after another on the line, so a superscript split over several
    /// runs joins the line of the text beside it whole. One pass over the line.
    fn joined_underlines(&self, pieces: &[Piece]) -> Vec<bool> {
        let items = &self.layout.itemized.items;
        let underlined: Vec<Option<&RunStyle>> = pieces
            .iter()
            .map(|piece| {
                let id = match &piece.kind {
                    PieceKind::Text { item, .. } | PieceKind::Hyphen { item, .. } => {
                        match items.get(*item) {
                            Some(Item::Text(run)) => Some(run.style),
                            _ => None,
                        }
                    }
                    PieceKind::Tab { item, .. } => match items.get(*item) {
                        Some(Item::Tab(style)) => Some(*style),
                        _ => None,
                    },
                    _ => None,
                };
                id.and_then(|id| self.document.run_style(id))
                    .filter(|style| style.underline().is_some())
            })
            .collect();
        let mut joined = Vec::with_capacity(underlined.len() + 1);
        for stretch in underlined.split(Option::is_none) {
            let on_baseline = stretch
                .iter()
                .flatten()
                .any(|style| style.vertical() == VerticalPosition::Baseline);
            joined.extend(std::iter::repeat_n(on_baseline, stretch.len()));
            // The piece that ends the stretch, if any.
            joined.push(false);
        }
        joined.truncate(underlined.len());
        joined
    }
}

/// The underline over `spans.0` and the strikethrough over `spans.1` (start and end) of
/// text in `style` drawn in `face`, at the places and in the thickness the face gives, the
/// underline as [`underline_lines`] draws its kind, in the underline's colour or the
/// text's `color`. The strikethrough goes through the text at the size it is drawn at and
/// on its baseline (`at.0`); the underline goes at the size and on the baseline
/// [`Painting::underline_place`] gives (`at.1`): for small capitals, and a superscript in
/// a stretch of underlined text that holds text on the baseline, the run's formatted size
/// on its baseline, one continuous line with no step, as Word's reference of
/// `E-underline.docx` shows them (#309), moved by its position (`w:position`); for a
/// superscript in a stretch with no such text, its drawn size on its raised baseline
/// (`E-underline-24`, case 19).
fn decorations(
    face: &FontFace,
    at: ((Pt, f64), (Pt, f64)),
    style: &RunStyle,
    (spans, full): (&[(f64, f64)], (f64, f64)),
    color: Color,
    out: &mut Vec<DisplayItem>,
) {
    let ((size, baseline), (underline_size, underline_baseline)) = at;
    let units = f64::from(face.units_per_em().max(1));
    let scale = size.0 / units;
    if let Some(underline) = style.underline() {
        let scale = underline_size.0 / units;
        let baseline = underline_baseline;
        let line_color = match underline.color() {
            ColorValue::Rgb(color) => color,
            ColorValue::Auto => color,
        };
        let (strokes, (position, thickness)) = match underline_lines(underline.kind()) {
            UnderlineLines::Single(style) => {
                (vec![(style, 1.0, 0.0)], underline_on_grid(face, scale))
            }
            UnderlineLines::Wave(pen) => {
                let swing = Pt(WAVE_SWING * underline_size.0);
                let middle = -WAVE_MIDDLE * underline_size.0;
                (vec![(LineStyle::Wavy(swing), 1.0, 0.0)], (middle, pen))
            }
            UnderlineLines::Face(strokes) => {
                (strokes, decoration(face, Decoration::Underline, scale))
            }
        };
        for (start, end) in spans {
            push_lines(
                out,
                strokes.clone(),
                *start,
                *end,
                baseline - position,
                thickness,
                line_color,
            );
        }
    }
    let strikes = match (style.strike(), style.double_strike()) {
        (_, true) => Some(2),
        (true, false) => Some(1),
        (false, false) => None,
    };
    if let Some(count) = strikes {
        let (position, thickness) = decoration(face, Decoration::Strikeout, scale);
        // A double strike: two lines a thickness above and below the face's place.
        // Hypothesis until a Word reference (`E-strike.docx`).
        let kind = if count == 2 {
            [(LineStyle::Solid, 1.0, -1.0), (LineStyle::Solid, 1.0, 1.0)].to_vec()
        } else {
            [(LineStyle::Solid, 1.0, 0.0)].to_vec()
        };
        push_lines(
            out,
            kind,
            full.0,
            full.1,
            baseline - position,
            thickness,
            color,
        );
    }
}

impl Painting<'_, '_, '_> {
    /// A tab of item `item`, `span` its start and width, on `baseline`, on a line from
    /// `bounds.0` to `bounds.1`, `joins` whether its underline joins that of text on the
    /// baseline ([`Self::underline_place`]): the highlight or shading of its run style behind it,
    /// and its underline, strikethrough and leader in front, as the text of that style
    /// would have them. Its font is the one its line measured it in: the complex-script
    /// font for complex-script or right-to-left text.
    fn tab(
        &mut self,
        (item, joins): (usize, bool),
        leader: TabLeader,
        span: (f64, Pt),
        baseline: f64,
        bounds: (f64, f64),
        (behind, front): (&mut Vec<DisplayItem>, &mut Vec<DisplayItem>),
    ) {
        let Some(Item::Tab(style_id) | Item::PositionTab(_, style_id)) =
            self.layout.itemized.items.get(item)
        else {
            return;
        };
        let style = self
            .document
            .run_style(*style_id)
            .cloned()
            .unwrap_or_default();
        let (family, formatted, bold, italic) = if style.complex_script() || style.rtl() {
            (
                style.fonts().complex_script().to_owned(),
                style.size_complex_script(),
                style.bold_complex_script(),
                style.italic_complex_script(),
            )
        } else {
            (
                style.fonts().ascii().to_owned(),
                style.size(),
                style.bold(),
                style.italic(),
            )
        };
        let choice = self.fonts.choose(&family, bold, italic);
        let face = choice.face.and_then(|id| self.fonts.face(id));
        let shaping = face.as_deref().map(ShapingFace::face);
        // A leader another font draws, since the tab's own lacks its character, keeps the size
        // the tab's font recommends: a hypothesis, no reference of Word shows one.
        let size = drawn_size(&style, formatted, false, shaping);
        let raised = baseline - rise_at(&style, formatted, face.as_deref());
        let underline_at =
            self.underline_place(joins, &style, (formatted, size), (baseline, raised));
        let background = self.background_of(&style, behind, span, bounds);
        let color = text_color(style.color(), background);
        let (x, width) = span;
        if width.0 <= 0.0 {
            return;
        }
        if let Some(face) = &face {
            // Word strikes a list label out, but not the tab after it
            // (`E-list-label-mark-style.docx`, case 05), which the label's highlight covers
            // (`E-list-label-mark-highlight.docx`, case 02).
            let label = self.layout.itemized.label;
            let style = if label.is_some_and(|label| item < label.with_suffix) {
                style.clone().with_strike(false).with_double_strike(false)
            } else {
                style.clone()
            };
            // A words-only underline leaves tabs out, as it does spaces.
            let words_only = style
                .underline()
                .is_some_and(|underline| underline.kind() == UnderlineKind::Words);
            let spans = if words_only {
                Vec::new()
            } else {
                vec![(x, x + width.0)]
            };
            let full = (x, x + width.0);
            decorations(
                face.face(),
                ((size, raised), underline_at),
                &style,
                (&spans, full),
                color,
                front,
            );
        }
        let look = Look {
            family: &family,
            bold,
            italic,
            size,
            scale: f64::from(style.scale()) / 100.0,
            color,
        };
        self.leader(look, choice, leader, x, width.0, raised, front);
    }

    /// The separator of item `item`, `span` its start and width, on `baseline`: a line
    /// where the font of its run style strikes text out, as thick as that stroke, in the
    /// style's colour. Word draws it there in the references of `generated/contract-de`,
    /// `cv-en-academic` and `invoice-en-decimal` (Liberation Sans at 11 and 9 pt,
    /// Liberation Serif at 12 pt), within the 0.65 pt of their rasters; its thickness is
    /// a hypothesis until a Word render (`E-footnote-separator.docx`).
    fn separator(
        &mut self,
        item: usize,
        (x, width): (f64, Pt),
        baseline: f64,
        out: &mut Vec<DisplayItem>,
    ) {
        let Some(Item::Separator(_, style_id)) = self.layout.itemized.items.get(item) else {
            return;
        };
        let style = self
            .document
            .run_style(*style_id)
            .cloned()
            .unwrap_or_default();
        let choice = self
            .fonts
            .choose(style.fonts().ascii(), style.bold(), style.italic());
        let Some(face) = choice.face.and_then(|id| self.fonts.face(id)) else {
            return;
        };
        let face = face.face();
        let size = drawn_size(&style, style.size(), false, Some(face));
        let scale = size.0 / f64::from(face.units_per_em().max(1));
        let (position, thickness) = decoration(face, Decoration::Strikeout, scale);
        push_lines(
            out,
            vec![(LineStyle::Solid, 1.0, 0.0)],
            x,
            x + width.0,
            baseline - position,
            thickness,
            text_color(style.color(), None),
        );
    }

    /// The leader of a tab drawn in `look`, whose font is `choice`, from `x` over
    /// `width`, as Word's references of `E-tab-leader.docx` show it (#309): whole glyphs
    /// of that font or, when it lacks the character, of a font that has it, also for the
    /// underscore and the heavy leader, which are both '_' (the heavy one is no thicker).
    /// The glyphs stand on a grid that starts at the left edge of the page, its pitch the
    /// glyph's advance at the tab's size and character scale rounded to 1/600 in, one in
    /// every cell wholly between the start of the tab and the text after it: so the
    /// leader ends up to a pitch before the stop. In a table cell the grid starts there
    /// too (Word's references of `generated/contract-ru`, `contract-uk` and
    /// `contract-de`, #789). A leader that could take more than
    /// [`MAX_LEADER_GLYPHS`] glyphs, or whose pitch rounds to nothing, is a dotted,
    /// dashed or solid line instead, and reported; what Word draws there is a
    /// hypothesis.
    #[allow(clippy::too_many_arguments)] // reason: the tab's look, font, place and layer
    fn leader(
        &mut self,
        look: Look<'_>,
        choice: Choice,
        leader: TabLeader,
        x: f64,
        width: f64,
        baseline: f64,
        out: &mut Vec<DisplayItem>,
    ) {
        let (character, fallback) = match leader {
            TabLeader::None => return,
            TabLeader::Dot => ('.', LineStyle::Dotted),
            TabLeader::Hyphen => ('-', LineStyle::Dashed),
            TabLeader::MiddleDot => ('\u{00B7}', LineStyle::Dotted),
            TabLeader::Underscore | TabLeader::Heavy => ('_', LineStyle::Solid),
        };
        // Each glyph stands for the leader's character ([`LeaderItem::glyphs`]). In a symbol
        // font that has the character's code U+F000 above it, or that is not installed, the
        // glyphs stand for that code, as text in such a font does: Word's PDF reads the
        // leaders of a tab in Officewright Test Symbol as U+F05F, U+F02E, U+F02D and U+F0B7
        // (E-tab-leader-no-underscore, cases 01 to 05), whatever font draws them.
        let code = char::from_u32(0xF000 | u32::from(character)).filter(|&code| {
            let drawn = |id| self.fonts.has_glyph(id, code);
            choice.symbol && (!choice.installed || choice.face.is_some_and(drawn))
        });
        let choice = match choice.face {
            Some(id) if self.fonts.has_glyph(id, character) => choice,
            _ => match self
                .fonts
                .covering(character, look.family, look.bold, look.italic)
            {
                Some(covering) => {
                    if let Some(id) = covering.face {
                        self.fonts
                            .report_fallback(look.family, id, character, self.location);
                    }
                    covering
                }
                None => {
                    self.fonts.missing(character, self.location);
                    return;
                }
            },
        };
        let Some(face_id) = choice.face else {
            return;
        };
        let Some(face) = self.fonts.face(face_id) else {
            return;
        };
        let face = face.face();
        let scale = look.size.0 / f64::from(face.units_per_em().max(1));
        let Some(glyph) = face.glyph_id(character) else {
            return;
        };
        // The character scale (`w:w`) of the tab's style widens or narrows each glyph.
        let advance = f64::from(face.advance_width(glyph).unwrap_or(0)) * scale * look.scale;
        if advance <= 0.0 || width <= 0.0 {
            return;
        }
        let pitch = on_grid(advance);
        let leader = LeaderItem {
            run: GlyphItem {
                face: face_id,
                size: look.size,
                color: look.color,
                h_scale: look.scale,
                synthetic_bold: choice.synthetic_bold,
                synthetic_italic: choice.synthetic_italic,
                typographic_ascent: choice.typographic_ascent,
                origin: Point {
                    x: Pt(x),
                    y: Pt(baseline),
                },
                clusters: Vec::new(),
            },
            width: Pt(width),
            character: code.unwrap_or(character),
            glyph,
            space: None,
            pitch,
        };
        let most = leader.most();
        if most == 0 {
            return;
        }
        if most > MAX_LEADER_GLYPHS || most > self.leaders.left {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                self.location,
                format!(
                    "a tab leader that would take more than {MAX_LEADER_GLYPHS} glyphs, or more \
                     than the {MAX_RUN_LEADER_GLYPHS} the leaders of a document take together, \
                     is drawn as a line"
                ),
            );
            let (position, thickness) = decoration(face, Decoration::Underline, scale);
            push_lines(
                out,
                vec![(fallback, 1.0, 0.0)],
                x,
                x + width,
                baseline - position,
                thickness,
                look.color,
            );
            return;
        }
        // Word draws a space of the leader's font on each side of it where it does not reach
        // what is beside it (`LeaderItem::runs`). A font that has no space, or none the PDF
        // can embed, draws none, a hypothesis; it reports nothing, since nothing else is
        // drawn for the space.
        let space = face
            .glyph_id(' ')
            .filter(|_| self.fonts.has_glyph_to_add(face_id, ' '));
        self.leaders.left -= most;
        out.push(DisplayItem::Leader(LeaderItem { space, ..leader }));
    }

    /// Adds the floating object of item `item`, if it is one, to the page's floats,
    /// positioned from its anchor (`float_position`), and what it keeps the body's text
    /// out of to [`Painting::exclusions`], where text wraps around it.
    fn float(&mut self, item: usize, anchor: (f64, (f64, f64), f64)) {
        let Some(page) = self.page else {
            return;
        };
        let Some(Item::Anchored(path)) = self.layout.itemized.items.get(item) else {
            return;
        };
        let Some(Inline::Anchored(object)) = inline_at(self.paragraph.inlines(), path) else {
            return;
        };
        let size = self.layout.frame_size(item, object.size());
        let (x, y) = float_position(self.document, (object, size), &page, anchor);
        // The text of a text box is measured line by line (`text_box`). A picture that
        // reaches past an edge shows as much of itself as the document wants, as one along
        // the edges of a cover does.
        if !matches!(object.content(), ObjectContent::TextBox(_))
            && off_page(self.document, object, (x, y), (page.width, page.height))
        {
            self.fonts.report_once(
                ReportKind::Overflow,
                self.location,
                "a floating picture or shape is placed wholly outside its page, where no page \
                 shows it"
                    .to_owned(),
            );
        }
        let points = self.exclusions.as_ref().map_or(0, |(_, points)| *points);
        match (
            &mut self.exclusions,
            Exclusion::within(self.document, object, (size, (x, y)), points),
        ) {
            (_, None) => {}
            (Some((exclusions, points)), Some(exclusion)) => {
                let shown = (object.content(), size);
                let kept = exclusion.past_frame((x, y), size);
                if kept.is_some_and(|room| turned_past_room(self.document, shown, room)) {
                    self.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        self.location,
                        ROOM_OF_UPRIGHT_FRAME.to_owned(),
                    );
                }
                // Without a wrap polygon of three points at least and
                // `MAX_OUTLINE_POINTS` at most, or past the points the page has left of
                // `MAX_PAGE_OUTLINE_POINTS`, text wrapped tight or through goes around the
                // frame.
                if matches!(object.wrap(), Wrap::Tight | Wrap::Through)
                    && exclusion.outline.is_none()
                {
                    self.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        self.location,
                        "text wrapped tight or through a floating object goes around its \
                         frame, not its outline"
                            .to_owned(),
                    );
                }
                *points = points.saturating_sub(exclusion.outline_points());
                exclusions.push(exclusion);
            }
            (None, Some(_)) => self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                self.location,
                NOT_AROUND_FRAME_FLOATS.to_owned(),
            ),
        }
        let mut items = Vec::new();
        let turned = room_past_frame(self.document, (object.content(), size), Insets::default());
        let (top, bottom) = (y - turned.top().0, y + size.height().0 + turned.bottom().0);
        // An object in a link takes the link over its frame, the turned one where it takes
        // the room of that, before the links of a text box's own text, which viewers then
        // find over it.
        if let Some(target) = crate::links::target_of(&self.layout.itemized, item) {
            items.push(DisplayItem::Link {
                at: Point {
                    x: Pt(x - turned.left().0),
                    y: Pt(top),
                },
                width: Pt(size.width().0 + turned.left().0 + turned.right().0),
                height: Pt(bottom - top),
                target,
            });
        }
        let at = Point { x: Pt(x), y: Pt(y) };
        self.content(item, object.content(), (at, size), &mut items);
        self.floats.push(Float {
            behind: object.behind_text(),
            z_order: object.z_order(),
            top: Pt(top),
            bottom: Pt(bottom),
            items,
        });
    }

    /// Adds to `out` what the inline object of item `item` shows, its box's top left
    /// corner at `x`, `top`: inside the room it takes ([`room_past_frame`]), and `raise` higher
    /// where that is the space laid out above its line and the object is raised by it
    /// ([`raised_by_space_before`](crate::ir::InlineObject::raised_by_space_before)).
    fn object(&mut self, item: usize, x: f64, top: f64, raise: f64, out: &mut Vec<DisplayItem>) {
        let Some(Item::Object(path)) = self.layout.itemized.items.get(item) else {
            return;
        };
        let Some(Inline::Object(object)) = inline_at(self.paragraph.inlines(), path) else {
            return;
        };
        let (size, extent) = object.placed(self.layout.narrower);
        let size = self.layout.frame_size(item, size);
        let shown = (object.content(), size);
        if turned_past_room(self.document, shown, object.effect_extent()) {
            self.fonts.report_once(
                ReportKind::FeatureUnsupported,
                self.location,
                ROOM_OF_UPRIGHT_FRAME.to_owned(),
            );
        }
        let extent = room_past_frame(self.document, shown, extent);
        let raise = if object.raised_by_space_before() {
            raise
        } else {
            0.0
        };
        let at = Point {
            x: Pt(x + extent.left().0),
            y: Pt(top + extent.top().0 - raise),
        };
        self.content(item, object.content(), (at, size), out);
    }

    /// Adds to `out` what `content`, shown by the object of item `item`, draws in its
    /// frame, whose top left corner is at `at`.
    fn content(
        &mut self,
        item: usize,
        content: &ObjectContent,
        (at, size): (Point, Size),
        out: &mut Vec<DisplayItem>,
    ) {
        match content {
            ObjectContent::Picture(picture) => out.push(DisplayItem::Image(ImageItem {
                image: picture.image(),
                at,
                width: size.width(),
                height: size.height(),
                crop: picture.crop(),
                rotation: picture.rotation(),
                flip_horizontal: picture.flip_horizontal(),
                flip_vertical: picture.flip_vertical(),
            })),
            ObjectContent::TextBox(text_box) => self.text_box(item, text_box, (at, size), out),
            ObjectContent::Shape(shape) => paint_shape(shape, (at, size), out),
        }
    }

    /// Adds to `out` what `text_box`, shown by the object of item `item`, draws in its
    /// frame, whose top left corner is at `at`: its fill, its paragraphs inside its insets
    /// and where its anchor puts them down the box, and its outline along the frame.
    ///
    /// Text taller than the room inside the insets starts at its top, whatever its anchor,
    /// and is cut off at the bottom inset ([`TextBoxFit::Cut`]), though the default of
    /// `vertOverflow` is `overflow` (ECMA-376 Part 1, §21.1.2.1.1): Word's render of
    /// `word-rules/E-textbox-anchor.docx` shows three of the six lines of a box 48 pt tall,
    /// and its PDF holds the text of all six (cases 04 to 06). The fourth line starts at the
    /// inset there, so that a cut below the last whole line would look the same; one at the
    /// frame would show the tops of its letters. Hypotheses until a Word render: the inset is
    /// where the text is cut, a line across it is cut through, a box whose insets leave no room
    /// cuts nothing off, `overflow` written out changes nothing, a VML box is cut alike, and
    /// pictures, shading and borders are cut as the text is.
    fn text_box(
        &mut self,
        item: usize,
        text_box: &TextBox,
        (at, size): (Point, Size),
        out: &mut Vec<DisplayItem>,
    ) {
        let (left, top) = (at.x.0, at.y.0);
        let (width, height) = (size.width().0, size.height().0);
        if let Some(color) = text_box.fill() {
            out.push(DisplayItem::Rect {
                at,
                width: size.width(),
                height: size.height(),
                color,
            });
        }
        let layout = self.layout;
        if let Some(laid) = layout.text_box(item) {
            let insets = text_box.insets();
            // Centred text, as DrawingML describes it: Word's references of
            // `letter-cfpb-validation-notice` and its `-es` twin draw the text of a centred
            // box where this puts it, to a few tenths of a point (#465, #541), and so does
            // `word-rules/E-textbox-anchor.docx`, case 03, with bottom text.
            let room = height - insets.top().0 - insets.bottom().0;
            // Insets that leave no room would cut all of the text off.
            let cuts = text_box.fit() == TextBoxFit::Cut && room > 0.0;
            let cut = (cuts && laid.height > room + CUTS).then(|| top + insets.top().0 + room);
            let free = (room - laid.height).max(0.0);
            let start = top
                + insets.top().0
                + match text_box.anchor() {
                    TextBoxAnchor::Center => free / 2.0,
                    TextBoxAnchor::Bottom => free,
                    _ => 0.0,
                };
            let first = out.len();
            if let Some(bottom) = cut {
                // Cut at its bottom only: at the other sides nothing says that Word does.
                out.push(DisplayItem::PushClip {
                    at: Point {
                        x: Pt(left - UNCUT),
                        y: Pt(top - UNCUT),
                    },
                    width: Pt(width + 2.0 * UNCUT),
                    height: Pt(bottom - top + UNCUT),
                });
            }
            let mut cuts_text = false;
            for (block, inner, offset) in &laid.paragraphs {
                let Some(Block::Paragraph(paragraph)) = text_box.blocks().get(*block) else {
                    continue;
                };
                crate::tables::report_bar(paragraph, self.location, self.fonts);
                let mut painting = Painting {
                    document: self.document,
                    paragraph,
                    layout: inner,
                    fonts: &mut *self.fonts,
                    location: self.location,
                    background: text_box.fill().or(self.background),
                    leaders: &mut *self.leaders,
                    // Floating objects in a box are left out, and reported, as the box is
                    // laid out.
                    page: None,
                    floats: Vec::new(),
                    exclusions: None,
                    // Hypothesis, as no reference shows them: in a text box, bar tabs
                    // reach only through the lines.
                    bar_reach: (0.0, 0.0),
                };
                let origin = Point {
                    x: Pt(left + insets.left().0),
                    y: Pt(start + offset),
                };
                let lines = 0..inner.lines.len();
                // Its borders, as the box keeps room for them (#597).
                let above = crate::paragraph::box_neighbour(text_box, block.checked_sub(1));
                let borders = crate::paragraph::box_borders(
                    above,
                    paragraph.props(),
                    crate::paragraph::box_neighbour(text_box, block.checked_add(1)),
                );
                let joined = match above.filter(|_| borders.shares_above) {
                    Some(above) => {
                        crate::paragraph::space_between(self.document, above, paragraph.props()).0
                    }
                    None => 0.0,
                };
                let before = out.len();
                let gap = painting.paint_shading(
                    lines.clone(),
                    origin,
                    (borders.top, borders.bottom),
                    above.map(|above| (above, joined)),
                    out,
                );
                if let Some(gap) = gap {
                    gap.lay(out, first..before);
                }
                painting.paint_borders(lines.clone(), origin, (&borders, joined), out);
                painting.paint(lines, origin, out);
                // The lines that start above the cut, which the page may show.
                let mut shown = inner.lines.len();
                if let Some(bottom) = cut {
                    let mut line_top = origin.y.0;
                    shown = 0;
                    for line in &inner.lines {
                        let line_bottom = line_top + line.advance();
                        shown += usize::from(line_top < bottom);
                        cuts_text |= !line.pieces.is_empty() && line_bottom > bottom + CUTS;
                        line_top = line_bottom;
                    }
                }
                if let Some(page) = self.page {
                    let of = (self.document, paragraph);
                    past_lines(
                        of,
                        (inner, 0..shown),
                        origin,
                        (page.width, page.height),
                        self.fonts,
                    )
                    .report(self.fonts, self.location);
                }
            }
            if let Some(bottom) = cut {
                // The painter leaves out a link of which the cut leaves less than a link may
                // be; one smaller than that in itself is left out wherever it is.
                let cuts_links = out.iter().skip(first).any(|item| match item {
                    DisplayItem::Link {
                        at, width, height, ..
                    } => width.0.min(height.0) >= MIN_LINK && bottom - at.y.0 < MIN_LINK,
                    _ => false,
                });
                out.push(DisplayItem::PopClip);
                if cuts_text {
                    self.fonts.report_once_at(
                        ReportKind::Overflow,
                        self.location,
                        "text taller than its text box is cut off at the box's bottom inset"
                            .to_owned(),
                    );
                }
                if cuts_links {
                    self.fonts.report_once_at(
                        ReportKind::Overflow,
                        self.location,
                        "links that a text box cuts off at its bottom inset are left out"
                            .to_owned(),
                    );
                }
            }
        }
        if let Some(outline) = text_box.outline() {
            // The lines across reach over the ends of those down, so that the corners
            // are closed.
            let reach = outline.width().0 / 2.0;
            let (right, bottom) = (left + width, top + height);
            border_line(&outline, (left - reach, top), (right + reach, top), out);
            border_line(
                &outline,
                (left - reach, bottom),
                (right + reach, bottom),
                out,
            );
            border_line(&outline, (left, top), (left, bottom), out);
            border_line(&outline, (right, top), (right, bottom), out);
        }
    }
}

/// Adds to `out` what `shape` draws in a frame whose top left corner is at `at`: a
/// rectangle's fill, then its bevel, then the line along its geometry.
fn paint_shape(shape: &Shape, (at, size): (Point, Size), out: &mut Vec<DisplayItem>) {
    let (left, top) = (at.x.0, at.y.0);
    let (width, height) = (size.width().0, size.height().0);
    let (right, bottom) = (left + width, top + height);
    let rect = |x: f64, y: f64, width: f64, height: f64, color: Color| DisplayItem::Rect {
        at: Point { x: Pt(x), y: Pt(y) },
        width: Pt(width),
        height: Pt(height),
        color,
    };
    if shape.geometry() == ShapeGeometry::Rectangle {
        if let Some(color) = shape.fill() {
            out.push(rect(left, top, width, height, color));
        }
        if let Some(bevel) = shape.bevel().filter(|bevel| bevel.width().0 > 0.0) {
            // The bands across take the corners; those down stand between them.
            let across = bevel.width().0.min(height / 2.0);
            let down = bevel.width().0.min(width / 2.0);
            let between = height - 2.0 * across;
            out.push(rect(left, top, width, across, bevel.top_left()));
            if between > 0.0 {
                out.push(rect(left, top + across, down, between, bevel.top_left()));
                out.push(rect(
                    right - down,
                    top + across,
                    down,
                    between,
                    bevel.bottom_right(),
                ));
            }
            out.push(rect(
                left,
                bottom - across,
                width,
                across,
                bevel.bottom_right(),
            ));
        }
    }
    let Some(line) = shape.line() else {
        return;
    };
    let mut push = |from: (f64, f64), to: (f64, f64)| {
        if from == to {
            return;
        }
        out.push(DisplayItem::Line(LineItem {
            from: Point {
                x: Pt(from.0),
                y: Pt(from.1),
            },
            to: Point {
                x: Pt(to.0),
                y: Pt(to.1),
            },
            width: line.width(),
            style: LineStyle::Shape(line.dash()),
            color: line.color(),
            of_text: false,
        }));
    };
    match shape.geometry() {
        ShapeGeometry::LineDown => push((left, top), (right, bottom)),
        ShapeGeometry::LineUp => push((left, bottom), (right, top)),
        // The sides across reach over the ends of those down, so that the corners are
        // closed.
        _ => {
            let reach = line.width().0 / 2.0;
            push((left - reach, top), (right + reach, top));
            push((left - reach, bottom), (right + reach, bottom));
            push((left, top), (left, bottom));
            push((right, top), (right, bottom));
        }
    }
}

/// How far the baseline of `run` in `style` and `face` is raised: superscripts up,
/// subscripts down.
fn rise(run: &TextRun, style: &RunStyle, face: Option<&ShapingFace>) -> f64 {
    rise_at(style, run.formatted_size, face)
}

/// How far the baseline of text in `style` and `face` is raised, at `size`, the size its
/// formatting gives: by its position, and a superscript up and a subscript down by the
/// offset the face recommends in its `OS/2` table (`ySuperscriptYOffset`,
/// `ySubscriptYOffset`, [`script_offset`]), but a superscript no further than its top
/// meets the top of the text beside it, a subscript no further than its bottom meets that
/// text's bottom, so that neither makes its line taller (#309, #586, #715).
///
/// Word measures the face for the second as GDI gives it at the 600 dpi of its printer,
/// each length in whole dots, then to the nearest half point ([`Reach`]). A superscript
/// rises by the top of the face at `size`, its ascent with its leading, less its ascent at
/// the size the superscript is drawn at ([`drawn_size`]); a subscript drops by the descent
/// at `size` less the descent at that size. A superscript in Calibri at 11 pt rises
/// 10.5 − 6.5 = 4 pt and a subscript drops 3 − 2 = 1 pt; the leading of Liberation Sans,
/// 67 units of 2048, lifts most of its superscripts half a point higher than its ascent
/// alone would (4 pt at 11 pt, not 3.5). The offset is taken at `size` to the nearest half
/// point: Noto Sans, whose subscript offset is 75 units of 1000, drops subscripts 3.5 pt at
/// 48 pt and 5.5 at 72.
///
/// This gives every shift of Word's references: superscripts and subscripts in Calibri
/// at every half point from 8 to 14 pt and at 16, 20, 24, 36 and 48 pt, and in Liberation
/// Sans from 8 to 14 pt (`tests/corpus/word-rules/E-superscript.docx`,
/// `E-superscript-sizes.docx`, `E-superscript-steps.docx`), and subscripts at 12 pt,
/// every point from 20 to 48 pt and 72 pt in Calibri, Liberation Sans, Noto Sans and Libre
/// Barcode 128 (`E-subscript-drop.docx`) and in the two fonts derived from Noto Sans
/// (`E-subscript-drop-derived.docx`): one with a descent 0.3 em deeper, which drops
/// subscripts as Noto Sans does, and one with a subscript offset of 0.3 em, which the
/// descent holds. Word writes its PDFs on its grid of dots, so a shift of 4.5 pt shows
/// there as 4.56. That a superscript's offset holds it down likewise is a hypothesis: in
/// Calibri and Liberation Sans it is larger than every rise.
pub(crate) fn rise_at(style: &RunStyle, size: Pt, face: Option<&ShapingFace>) -> f64 {
    let vertical = style.vertical();
    let shift = match vertical {
        VerticalPosition::Superscript | VerticalPosition::Subscript => {
            let shaping = face.map(ShapingFace::face);
            let drawn = Pt(half_point(drawn_size(style, size, false, shaping).0));
            let (beside, script) = (Reach::of(face, size), Reach::of(face, drawn));
            let offset = shaping
                .and_then(|face| script_offset(vertical, face, size.0))
                .map_or(f64::INFINITY, half_point);
            if vertical == VerticalPosition::Superscript {
                offset.min(beside.top - script.ascent)
            } else {
                -offset.min(beside.descent - script.descent)
            }
        }
        _ => 0.0,
    };
    style.position().0 + shift
}

/// How far a face reaches above and below the baseline as Word measures it to shift
/// superscripts and subscripts ([`rise_at`]), in points: the size in whole dots
/// ([`DOT`]), the face's ascent, descent and leading at that size each in whole dots, as
/// GDI gives them, and the ascent, the descent and the ascent with the leading each to
/// the nearest half point.
struct Reach {
    /// The ascent with the leading on it.
    top: f64,
    ascent: f64,
    descent: f64,
}

impl Reach {
    fn of(face: Option<&ShapingFace>, size: Pt) -> Self {
        // The size times 600 / 72 is exact for a size of whole half points, so 10.5 pt,
        // 87.5 dots, rounds up as Word rounds it: Word's PDF draws 10.5 pt text 88 dots,
        // 10.56 pt, high (`E-superscript-sizes.docx`).
        let em = Pt((size.0 * 600.0 / 72.0).round());
        let metrics = face.map_or_else(
            || no_font(em),
            |face| line_metrics(face.face(), em, TypoRule::default()),
        );
        let ascent = metrics.ascent.0.round();
        let points = |dots: f64| half_point(dots * DOT);
        Reach {
            top: points(ascent + metrics.leading.0.round()),
            ascent: points(ascent),
            descent: points(metrics.descent.0.round()),
        }
    }
}

/// `points` to the nearest half point.
fn half_point(points: f64) -> f64 {
    (points * 2.0).round() / 2.0
}

/// The glyphs `placed` of `piece` in clusters, each with the text it stands for: the source
/// characters of its drawn characters. A cluster's text runs to the next cluster's start in
/// the text, whichever order the glyphs are in (right-to-left text has them backwards). Soft
/// hyphens and zero-width spaces stand for no text, and a cluster of nothing else is left
/// out. `tables` are the run's when its characters correspond one to one.
fn clusters(
    itemized: &Itemized,
    run: &TextRun,
    placed: &[PlacedGlyph],
    piece: &Piece,
    tables: Option<&SourceTables>,
) -> Vec<(String, Vec<PlacedGlyph>)> {
    let hyphen = matches!(piece.kind, PieceKind::Hyphen { .. });
    let piece_end = match &piece.kind {
        PieceKind::Text { text, .. } => text.end,
        _ => run.range.end,
    };
    let mut starts: Vec<usize> = placed.iter().map(|glyph| glyph.cluster).collect();
    starts.sort_unstable();
    starts.dedup();
    let text_end = |cluster: usize| {
        starts
            .get(starts.partition_point(|&start| start <= cluster))
            .copied()
            .unwrap_or(piece_end)
            .max(cluster)
    };
    let mut out: Vec<(String, Vec<PlacedGlyph>)> = Vec::new();
    let mut index = 0;
    while let Some(first) = placed.get(index) {
        let mut end = index + 1;
        while placed
            .get(end)
            .is_some_and(|glyph| glyph.cluster == first.cluster)
        {
            end += 1;
        }
        let glyphs = placed.get(index..end).unwrap_or(&[]).to_vec();
        // Word's PDF text has a hyphen-minus where a line breaks at a soft hyphen, and
        // neither soft hyphens nor zero-width spaces anywhere (E-underline,
        // E-soft-hyphen-font, E-spacing-condensed).
        let text: String = if hyphen {
            "-".to_owned()
        } else if let Some(tables) = tables.filter(|_| run.sources.is_empty()) {
            tables.source_of(itemized, run, first.cluster..text_end(first.cluster))
        } else {
            expanded_source(itemized, run, first.cluster..text_end(first.cluster))
        };
        let invisible = |ch: char| matches!(ch, '\u{AD}' | '\u{200B}');
        index = end;
        if !text.is_empty() && text.chars().all(invisible) {
            // Nothing is drawn for them either, as in Word's PDF: glyphs with no text
            // would cut their word in two for a reader of the PDF's text.
            continue;
        }
        let text = text.chars().filter(|&ch| !invisible(ch)).collect();
        out.push((text, glyphs));
    }
    out
}

/// The source text of the drawn bytes `drawn` of `run`, whose drawn characters do not
/// correspond one to one to its source characters.
fn expanded_source(itemized: &Itemized, run: &TextRun, drawn: Range<usize>) -> String {
    let first = run.sources.partition_point(|(at, _)| *at < drawn.start);
    run.sources
        .iter()
        .skip(first)
        .take_while(|(at, _)| *at < drawn.end)
        .filter_map(|(_, source)| itemized.source.get(source.clone()))
        .collect()
}

/// The spans of `placed` that are words, leaving out spaces, where the glyphs are. The
/// glyphs of a cluster follow one another, and each run of them is looked at once, so the
/// work is in proportion to the glyphs, however many one cluster has (#399).
fn word_spans(itemized: &Itemized, placed: &[PlacedGlyph]) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let mut open: Option<(f64, f64)> = None;
    let mut clusters = placed.chunk_by(|a, b| a.cluster == b.cluster).peekable();
    while let Some(glyphs) = clusters.next() {
        let Some(cluster) = glyphs.first().map(|glyph| glyph.cluster) else {
            continue;
        };
        // The cluster's text runs to where the next one starts.
        let next = clusters
            .peek()
            .and_then(|next| next.first())
            .map_or(cluster.saturating_add(1), |next| next.cluster);
        let space = itemized
            .text
            .get(cluster..next.max(cluster))
            .is_some_and(|text| !text.is_empty() && text.chars().all(char::is_whitespace));
        for glyph in glyphs {
            let (start, end) = (glyph.x.0, glyph.x.0 + glyph.advance.0);
            match (space, open) {
                (true, Some(span)) => {
                    spans.push(span);
                    open = None;
                }
                (true, None) => {}
                (false, Some((from, _))) => open = Some((from, end)),
                (false, None) => open = Some((start, end)),
            }
        }
    }
    spans.extend(open);
    spans
}

/// Which decoration of a face.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decoration {
    Underline,
    Strikeout,
}

/// `value` rounded to [`WORD_GRID`].
fn on_grid(value: f64) -> f64 {
    (value / WORD_GRID).round() * WORD_GRID
}

/// Where a single underline's stroke is centred, up from the baseline, and its
/// thickness, in points at `scale` points per unit, as Word places and sizes it: the
/// distance of the stroke's top below the baseline and its thickness, from the face's
/// `post` table, each rounded to [`WORD_GRID`], its middle following from them. Calibri
/// (-232 and 134 units of 2048) gives the top 1.20 pt below the baseline and 0.72 pt
/// thick at 11 pt, 2.76 and 1.56 at 24 pt, as Word's references of `E-underline.docx`
/// and `E-underline-24.docx` show (#309). A thickness that rounds to nothing is one step
/// of the grid: ours, not Word's.
fn underline_on_grid(face: &FontFace, scale: f64) -> (f64, f64) {
    let (middle, thickness) = decoration(face, Decoration::Underline, scale);
    let below = on_grid(-(middle + thickness / 2.0));
    let thickness = on_grid(thickness).max(WORD_GRID);
    (-(below + thickness / 2.0), thickness)
}

/// Where a decoration's stroke is centred, up from the baseline, and its thickness, in
/// points at `scale` points per unit: from the face, else from the usual proportions
/// (an underline a tenth of an em below the baseline, a strikeout three tenths above,
/// a twentieth of an em thick).
pub(crate) fn decoration(face: &FontFace, which: Decoration, scale: f64) -> (f64, f64) {
    let units_per_em = f64::from(face.units_per_em().max(1));
    let metrics = match which {
        Decoration::Underline => face.underline_metrics(),
        Decoration::Strikeout => face.strikeout_metrics(),
    };
    let (top, thickness) = match metrics {
        Some(metrics) if metrics.thickness() > 0 => (
            f64::from(metrics.position()),
            f64::from(metrics.thickness()),
        ),
        _ => {
            // A face that gives none: a tenth of an em below the baseline, or three
            // tenths above, a twentieth thick. Ours, not Word's.
            let top = match which {
                Decoration::Underline => -0.1,
                Decoration::Strikeout => 0.3,
            };
            (top * units_per_em, 0.05 * units_per_em)
        }
    };
    ((top - thickness / 2.0) * scale, thickness * scale)
}

/// How the underline of a kind is drawn.
#[derive(Debug)]
enum UnderlineLines {
    /// One line where Word puts a single underline, and as thick
    /// ([`underline_on_grid`]).
    Single(LineStyle),
    /// Word's wave, drawn with a pen this many points wide ([`WAVE_PEN`]).
    Wave(f64),
    /// Strokes in the face's place and thickness ([`decoration`]): each with its style,
    /// its thickness as a multiple of the face's, and its offset from the face's place in
    /// thicknesses.
    Face(Vec<(LineStyle, f64, f64)>),
}

/// How an underline of `kind` is drawn. A single underline, one of words only and the
/// thin dotted and dashed ones are where Word puts them, and as thick
/// ([`underline_on_grid`]), and a wavy one is Word's wave, as Word's references of
/// `E-underline.docx` (11 pt) and `E-underline-24.docx` (24 pt) show them (#309); the
/// heavy dotted and dashed ones have the thin ones' dashes. No one rule fits the place
/// and thickness of the double, thick, heavy and wavy double ones at both sizes yet, so
/// they stay hypotheses until a Word render: doubles a thickness above and below, heavy
/// kinds twice as thick, wavy doubles further apart.
fn underline_lines(kind: UnderlineKind) -> UnderlineLines {
    use UnderlineDashes as Pattern;

    let single = |pattern| UnderlineLines::Single(LineStyle::Dashes(pattern));
    let heavy = |style| UnderlineLines::Face(vec![(style, 2.0, 0.0)]);
    let heavy_dashes = |pattern| heavy(LineStyle::Dashes(pattern));
    match kind {
        UnderlineKind::Double => UnderlineLines::Face(vec![
            (LineStyle::Solid, 1.0, -1.0),
            (LineStyle::Solid, 1.0, 1.0),
        ]),
        UnderlineKind::WavyDouble => UnderlineLines::Face(vec![
            (LineStyle::Wave, 1.0, -1.5),
            (LineStyle::Wave, 1.0, 1.5),
        ]),
        UnderlineKind::Thick => heavy(LineStyle::Solid),
        UnderlineKind::Dotted => single(Pattern::Dotted),
        UnderlineKind::DottedHeavy => heavy_dashes(Pattern::Dotted),
        UnderlineKind::Dash => single(Pattern::Dash),
        UnderlineKind::DashedHeavy => heavy_dashes(Pattern::Dash),
        UnderlineKind::DashLong => single(Pattern::DashLong),
        UnderlineKind::DashLongHeavy => heavy_dashes(Pattern::DashLong),
        UnderlineKind::DotDash => single(Pattern::DotDash),
        UnderlineKind::DashDotHeavy => heavy_dashes(Pattern::DotDash),
        UnderlineKind::DotDotDash => single(Pattern::DotDotDash),
        UnderlineKind::DashDotDotHeavy => heavy_dashes(Pattern::DotDotDash),
        UnderlineKind::Wave => UnderlineLines::Wave(WAVE_PEN),
        UnderlineKind::WavyHeavy => UnderlineLines::Wave(HEAVY_WAVE_PEN),
        _ => UnderlineLines::Single(LineStyle::Solid),
    }
}

/// Adds horizontal `strokes` from `start` to `end`, centred `centre` (down the page)
/// plus each stroke's offset.
fn push_lines(
    out: &mut Vec<DisplayItem>,
    strokes: Vec<(LineStyle, f64, f64)>,
    start: f64,
    end: f64,
    centre: f64,
    thickness: f64,
    color: Color,
) {
    if end <= start {
        return;
    }
    for (style, factor, offset) in strokes {
        let y = Pt(centre + offset * thickness);
        out.push(DisplayItem::Line(LineItem {
            from: Point { x: Pt(start), y },
            to: Point { x: Pt(end), y },
            width: Pt(thickness * factor),
            style,
            color,
            of_text: true,
        }));
    }
}

/// The colour `shading` fills with: the fill, the pattern colour, or a mix of the two
/// for a percentage. Other patterns are drawn as an even mix with the share of
/// the pattern colour they cover, and reported.
pub(crate) fn fill_color(
    shading: &Shading,
    fonts: &mut Fonts<'_>,
    location: &Location,
) -> Option<Color> {
    if let Share::Approximate(_) = pattern_share(shading.pattern()) {
        fonts.report_once(
            ReportKind::FeatureUnsupported,
            location,
            "a shading pattern of stripes or crosses is drawn as an even tint".to_owned(),
        );
    }
    tint(shading)
}

/// The colour [`fill_color`] gives, with nothing reported.
fn tint(shading: &Shading) -> Option<Color> {
    let color = match shading.color() {
        ColorValue::Rgb(color) => color,
        ColorValue::Auto => Color::BLACK,
    };
    let fill = match shading.fill() {
        ColorValue::Rgb(fill) => Some(fill),
        ColorValue::Auto => None,
    };
    let (Share::Exact(share) | Share::Approximate(share)) = pattern_share(shading.pattern());
    if share <= 0.0 {
        return fill;
    }
    let under = fill.unwrap_or(Color::WHITE);
    Some(mix(color, under, share))
}

/// The colour of text whose formatting gives `value`, on `background`: automatic text
/// is black, or white on a dark background.
fn text_color(value: ColorValue, background: Option<Color>) -> Color {
    match value {
        ColorValue::Rgb(color) => color,
        ColorValue::Auto => match background {
            Some(background) if luma(background) < DARK_BACKGROUND => Color::WHITE,
            _ => Color::BLACK,
        },
    }
}

/// The luma of `color` with the weights of ITU-R BT.601 in thousandths, from 0 for black
/// to 255,000 for white: in whole numbers, so that a colour on the threshold compares
/// exactly (333333 is 0.2 of white's, which floating point makes a little less).
fn luma(color: Color) -> u32 {
    299 * u32::from(color.red()) + 587 * u32::from(color.green()) + 114 * u32::from(color.blue())
}

/// `share` of `top` over `under`.
fn mix(top: Color, under: Color, share: f64) -> Color {
    let channel = |a: u8, b: u8| {
        let value = f64::from(a) * share + f64::from(b) * (1.0 - share);
        value.round().clamp(0.0, 255.0) as u8
    };
    Color::rgb(
        channel(top.red(), under.red()),
        channel(top.green(), under.green()),
        channel(top.blue(), under.blue()),
    )
}

/// The share of a shading's pattern colour.
enum Share {
    Exact(f64),
    /// Of stripes and crosses, which are not drawn as such.
    Approximate(f64),
}

/// The share of the pattern colour in shading `pattern`.
fn pattern_share(pattern: ShadingPattern) -> Share {
    use ShadingPattern as P;
    let exact = |percent: f64| Share::Exact(percent / 100.0);
    match pattern {
        P::Clear => exact(0.0),
        P::Solid => exact(100.0),
        P::Percent5 => exact(5.0),
        P::Percent10 => exact(10.0),
        P::Percent12 => exact(12.5),
        P::Percent15 => exact(15.0),
        P::Percent20 => exact(20.0),
        P::Percent25 => exact(25.0),
        P::Percent30 => exact(30.0),
        P::Percent35 => exact(35.0),
        P::Percent37 => exact(37.5),
        P::Percent40 => exact(40.0),
        P::Percent45 => exact(45.0),
        P::Percent50 => exact(50.0),
        P::Percent55 => exact(55.0),
        P::Percent60 => exact(60.0),
        P::Percent62 => exact(62.5),
        P::Percent65 => exact(65.0),
        P::Percent70 => exact(70.0),
        P::Percent75 => exact(75.0),
        P::Percent80 => exact(80.0),
        P::Percent85 => exact(85.0),
        P::Percent87 => exact(87.5),
        P::Percent90 => exact(90.0),
        P::Percent95 => exact(95.0),
        P::HorizontalCross | P::DiagonalCross => Share::Approximate(0.75),
        P::ThinHorizontalCross | P::ThinDiagonalCross => Share::Approximate(0.44),
        P::ThinHorizontalStripe
        | P::ThinVerticalStripe
        | P::ThinReverseDiagonalStripe
        | P::ThinDiagonalStripe => Share::Approximate(0.25),
        _ => Share::Approximate(0.5),
    }
}

/// Which border of a paragraph's box one is: its top or left one, its bottom or right one, the
/// one between two paragraphs of it, or that one where the page ends below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    First,
    Last,
    Between,
    PageEnd,
}

/// Which of the nested frames of a box a line is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Outer,
    Middle,
    Inner,
}

impl Side {
    /// The lines of a border on this side of a box, each with its frame: a border of one line
    /// is of the outer frame, but between two paragraphs, where the first and the last line
    /// close the inner frame of each. Where the page ends between them, every line is of the
    /// outer frame.
    fn places(self, strokes: &Strokes) -> impl Iterator<Item = (Stroke, Place)> {
        let (first, middle, last) = match self {
            Self::First => (Place::Outer, Place::Middle, Place::Inner),
            Self::Last if strokes.several() => (Place::Inner, Place::Middle, Place::Outer),
            Self::Last | Self::PageEnd => (Place::Outer, Place::Outer, Place::Outer),
            Self::Between => (Place::Inner, Place::Middle, Place::Inner),
        };
        [
            Some((strokes.first, first)),
            strokes.middle.map(|stroke| (stroke, middle)),
            strokes.last.map(|stroke| (stroke, last)),
        ]
        .into_iter()
        .flatten()
    }
}

/// How far in from the outer edge of a border the lines of each frame that meet it end: at the
/// outer edge of its own line of that frame.
#[derive(Clone, Copy, Debug, Default)]
struct Nest {
    middle: f64,
    inner: f64,
}

impl Nest {
    fn at(self, place: Place) -> f64 {
        match place {
            Place::Outer => 0.0,
            Place::Middle => self.middle,
            Place::Inner => self.inner,
        }
    }
}

/// The [`Nest`] of `border` on `side` of a box: nothing without a border, whose lines run on to
/// the edge, or in one of one line. A line of the middle frame goes on to the outer edge of a
/// border that has none in the middle, as in a table. Down the page the outer and the middle
/// frame go on past the border between two paragraphs, and the inner one of the paragraph above
/// it ends at its first line; where the page ends there, all of them end at that border's end.
fn nest(border: Option<Border>, side: Side) -> Nest {
    let Some(strokes) = border.map(|border| border_strokes(&border)) else {
        return Nest::default();
    };
    let from_end = |stroke: Stroke| strokes.room() - stroke.at - stroke.width;
    let (inner, middle) = match side {
        Side::First => (
            strokes.last.map_or(0.0, |last| last.at),
            strokes.middle.map(|middle| middle.at),
        ),
        Side::Last => (from_end(strokes.first), strokes.middle.map(from_end)),
        Side::Between => (from_end(strokes.first), None),
        Side::PageEnd => (0.0, None),
    };
    Nest {
        middle: middle.unwrap_or(0.0),
        inner,
    }
}

/// Adds `border` from `from` to `to`, centred on them, as one line `width` wide with the dots or
/// dashes Word draws it with ([`borders::dashes`]), else with those of its kind.
fn plain_line(
    border: &Border,
    width: f64,
    from: (f64, f64),
    to: (f64, f64),
    out: &mut Vec<DisplayItem>,
) {
    let dashes = borders::dashes(border.style(), width);
    dashed_line(&border.with_width(Pt(width)), dashes, from, to, out);
}

/// A filled rectangle of `border`'s colour at `at`, `size` wide and high; none of no size.
fn border_rect(border: &Border, at: (f64, f64), size: (f64, f64)) -> Option<DisplayItem> {
    (size.0 > 0.0 && size.1 > 0.0).then(|| DisplayItem::Rect {
        at: Point {
            x: Pt(at.0),
            y: Pt(at.1),
        },
        width: Pt(size.0),
        height: Pt(size.1),
        color: match border.color() {
            ColorValue::Rgb(color) => color,
            ColorValue::Auto => Color::BLACK,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{
        ImageData, ImageFormat, InlineObject, LevelAlignment, ParagraphProps, PositionTab,
        PositionTabAlignment, RunFonts, Size, Suffix, TabKind, TabStop, Underline,
    };
    use crate::lists::Label;
    use crate::paragraph::lay_out_with;
    use crate::report::LayoutReport;
    use crate::shape::Shaper;
    use crate::testing::{
        book, minimal, patched, renamed, with_damaged_glyph, with_family, with_hyphen,
        with_middle_dot, with_period,
    };

    #[test]
    fn words_are_found_by_cluster_however_many_glyphs_a_cluster_has() {
        // Issue #399: the words a words-only underline covers are found cluster by cluster.
        // "ab cd", where "a" is drawn with three glyphs and "c" with two, makes two words.
        let glyph = |x: f64, cluster: usize| PlacedGlyph {
            glyph: officewright_font::GlyphId::new(1),
            x: Pt(x),
            y: Pt(0.0),
            advance: Pt(1.0),
            cluster,
        };
        let itemized = Itemized {
            text: "ab cd".to_owned(),
            ..Itemized::default()
        };
        let placed = [
            glyph(0.0, 0),
            glyph(1.0, 0),
            glyph(2.0, 0),
            glyph(3.0, 1),
            glyph(4.0, 2),
            glyph(5.0, 3),
            glyph(6.0, 3),
            glyph(7.0, 4),
        ];
        assert_eq!(word_spans(&itemized, &placed), [(0.0, 4.0), (5.0, 8.0)]);
        // A space that is the last cluster of the piece is no word; nor is a space of more
        // than one byte, which runs to where the next cluster starts.
        let text = |text: &str| Itemized {
            text: text.to_owned(),
            ..Itemized::default()
        };
        let trailing = [glyph(0.0, 0), glyph(1.0, 1), glyph(2.0, 2)];
        assert_eq!(word_spans(&text("ab "), &trailing), [(0.0, 2.0)]);
        let ideographic = [glyph(0.0, 0), glyph(1.0, 1), glyph(2.0, 4)];
        assert_eq!(
            word_spans(&text("a\u{3000}b"), &ideographic),
            [(0.0, 1.0), (2.0, 3.0)]
        );
        // One cluster of up to 262,144 glyphs is one word, found in time in proportion to
        // its glyphs: well under a second in all in a debug build, where the search for each
        // glyph's next cluster passed the bound at 131,072 glyphs.
        let started = std::time::Instant::now();
        for size in (14..=18).map(|power| 1_u32 << power) {
            let many: Vec<PlacedGlyph> = (0..size).map(|n| glyph(f64::from(n), 0)).collect();
            assert_eq!(word_spans(&text("H"), &many), [(0.0, f64::from(size))]);
            assert!(
                started.elapsed() < LINEAR_TIME,
                "clusters up to {size} glyphs took {:?}: finding words is no longer linear",
                started.elapsed()
            );
        }
    }

    /// The longest the clusters of the test above may take in all.
    const LINEAR_TIME: std::time::Duration = std::time::Duration::from_secs(10);

    #[test]
    fn floating_objects_go_where_their_references_and_placements_say() {
        use crate::ir::{HorizontalAnchor, ImageId, Picture, VerticalAnchor};

        // A page 600 x 800 with margins 72 left and top, 72 right, 72 bottom; the object is
        // 100 x 50, anchored at x 150 in a line from 300 to 320, in a paragraph whose top is
        // 280.
        let mut document = Document::default();
        let image: ImageId = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let page = |odd| PageBox {
            width: 600.0,
            height: 800.0,
            margins: [72.0, 72.0, 528.0, 728.0],
            column: [72.0, 528.0],
            odd,
        };
        let at = |across: (HorizontalReference, HorizontalPlacement),
                  down: (VerticalReference, VerticalPlacement),
                  odd: bool| {
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(100.0), Pt(50.0)),
                HorizontalAnchor::default()
                    .with_relative_to(across.0)
                    .with_placement(across.1),
                VerticalAnchor::default()
                    .with_relative_to(down.0)
                    .with_placement(down.1),
            );
            float_position(
                &document,
                (&object, object.size()),
                &page(odd),
                (150.0, (300.0, 320.0), 280.0),
            )
        };
        let offset = |d: f64| HorizontalPlacement::Offset(Pt(d));
        let down = |d: f64| VerticalPlacement::Offset(Pt(d));
        let align = HorizontalPlacement::Align;
        let valign = VerticalPlacement::Align;
        use AnchorHorizontalAlign as H;
        use AnchorVerticalAlign as V;
        use HorizontalReference as X;
        use VerticalReference as Y;
        // Offsets from each reference's start.
        let cases = [
            ((X::Page, offset(10.0)), (Y::Page, down(20.0)), (10.0, 20.0)),
            (
                (X::Margin, offset(10.0)),
                (Y::Margin, down(20.0)),
                (82.0, 92.0),
            ),
            (
                (X::Column, offset(0.0)),
                (Y::TopMargin, down(0.0)),
                (72.0, 0.0),
            ),
            (
                (X::Character, offset(5.0)),
                (Y::Line, down(5.0)),
                (155.0, 305.0),
            ),
            (
                (X::LeftMargin, offset(0.0)),
                (Y::Paragraph, down(-10.0)),
                (0.0, 270.0),
            ),
            (
                (X::RightMargin, offset(0.0)),
                (Y::BottomMargin, down(0.0)),
                (528.0, 728.0),
            ),
        ];
        for (across, vertical, expected) in cases {
            assert_eq!(
                at(across, vertical, true),
                expected,
                "{across:?} {vertical:?}"
            );
        }
        // Alignments within each reference.
        let cases = [
            (
                (X::Page, align(H::Center)),
                (Y::Page, valign(V::Center)),
                (250.0, 375.0),
            ),
            (
                (X::Margin, align(H::Right)),
                (Y::Margin, valign(V::Bottom)),
                (428.0, 678.0),
            ),
            (
                (X::Margin, align(H::Left)),
                (Y::Margin, valign(V::Top)),
                (72.0, 72.0),
            ),
            (
                (X::Character, align(H::Center)),
                (Y::Line, valign(V::Top)),
                (100.0, 300.0),
            ),
            // Within the margin areas: right in the right margin (528 to 600), centred in
            // the left one (0 to 72); at the bottom of the top margin (0 to 72), centred in
            // the bottom one (728 to 800).
            (
                (X::RightMargin, align(H::Right)),
                (Y::TopMargin, valign(V::Bottom)),
                (500.0, 22.0),
            ),
            (
                (X::LeftMargin, align(H::Center)),
                (Y::BottomMargin, valign(V::Center)),
                (-14.0, 739.0),
            ),
            // A line is aligned to from its top to its bottom (300 to 320): its bottom and
            // its centre.
            (
                (X::Column, align(H::Right)),
                (Y::Line, valign(V::Bottom)),
                (428.0, 270.0),
            ),
            (
                (X::Column, align(H::Center)),
                (Y::Line, valign(V::Center)),
                (250.0, 285.0),
            ),
            // Against its paragraph (top 280), centred and aligned bottom as aligned top:
            // at the paragraph's top (`E-anchor-paragraph-line` cases 03 to 05).
            (
                (X::Page, offset(0.0)),
                (Y::Paragraph, valign(V::Top)),
                (0.0, 280.0),
            ),
            (
                (X::Page, offset(0.0)),
                (Y::Paragraph, valign(V::Center)),
                (0.0, 280.0),
            ),
            (
                (X::Page, offset(0.0)),
                (Y::Paragraph, valign(V::Bottom)),
                (0.0, 280.0),
            ),
            (
                (X::Page, offset(0.0)),
                (Y::Paragraph, valign(V::Outside)),
                (0.0, 280.0),
            ),
        ];
        for (across, vertical, expected) in cases {
            assert_eq!(
                at(across, vertical, true),
                expected,
                "{across:?} {vertical:?}"
            );
        }
        // Inside and outside: the left (top) margin on odd pages, the right (bottom) one on
        // even pages, and the other way round.
        let inside = (X::InsideMargin, offset(0.0));
        let outside = (X::OutsideMargin, offset(0.0));
        let top_inside = (Y::InsideMargin, down(0.0));
        let top_outside = (Y::OutsideMargin, down(0.0));
        assert_eq!(at(inside, top_inside, true), (0.0, 0.0));
        assert_eq!(at(inside, top_inside, false), (528.0, 728.0));
        assert_eq!(at(outside, top_outside, true), (528.0, 728.0));
        assert_eq!(at(outside, top_outside, false), (0.0, 0.0));
        let margin_inside = (X::Margin, align(H::Inside));
        let margin_outside = (Y::Margin, valign(V::Outside));
        assert_eq!(at(margin_inside, margin_outside, true), (72.0, 678.0));
        assert_eq!(at(margin_inside, margin_outside, false), (428.0, 72.0));
        let margin_outside_across = (X::Margin, align(H::Outside));
        let margin_inside_down = (Y::Margin, valign(V::Inside));
        assert_eq!(
            at(margin_outside_across, margin_inside_down, true),
            (428.0, 72.0)
        );
        assert_eq!(
            at(margin_outside_across, margin_inside_down, false),
            (72.0, 678.0)
        );
    }

    #[test]
    fn an_alignment_places_the_box_an_object_s_effects_reach_and_an_offset_its_frame() {
        use crate::ir::{HorizontalAnchor, ImageId, Insets, Picture, VerticalAnchor};

        // Word's reference of `E-anchor-effects`: a picture whose shadow reaches 12 pt past
        // its left and right sides, 6 pt above it and 18 pt below it is placed by an offset
        // from its frame (cases 01 and 02) and, aligned left and top, with that box against
        // the margins (case 03). The page and the anchor are those of
        // `floating_objects_go_where_their_references_and_placements_say`; the object is
        // 100 x 50.
        let mut document = Document::default();
        let image: ImageId = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let page = PageBox {
            width: 600.0,
            height: 800.0,
            margins: [72.0, 72.0, 528.0, 728.0],
            column: [72.0, 528.0],
            odd: true,
        };
        let at = |across: (HorizontalReference, HorizontalPlacement),
                  down: (VerticalReference, VerticalPlacement),
                  [left, top, right, bottom]: [f64; 4]| {
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(100.0), Pt(50.0)),
                HorizontalAnchor::default()
                    .with_relative_to(across.0)
                    .with_placement(across.1),
                VerticalAnchor::default()
                    .with_relative_to(down.0)
                    .with_placement(down.1),
            )
            .with_effect_extent(
                Insets::default()
                    .with_left(Pt(left))
                    .with_top(Pt(top))
                    .with_right(Pt(right))
                    .with_bottom(Pt(bottom)),
            );
            float_position(
                &document,
                (&object, object.size()),
                &page,
                (150.0, (300.0, 320.0), 280.0),
            )
        };
        let offset = |d: f64| HorizontalPlacement::Offset(Pt(d));
        let down = |d: f64| VerticalPlacement::Offset(Pt(d));
        let align = HorizontalPlacement::Align;
        let valign = VerticalPlacement::Align;
        use AnchorHorizontalAlign as H;
        use AnchorVerticalAlign as V;
        use HorizontalReference as X;
        use VerticalReference as Y;
        let shadow = [12.0, 6.0, 12.0, 18.0];
        // Hypotheses below: a box reaching 4 pt past the left side and 20 pt past the
        // right one, 124 x 74 with the shadow's top and bottom.
        let uneven = [4.0, 6.0, 20.0, 18.0];
        let cases = [
            // Offsets place the frame.
            (
                (X::Margin, offset(144.0)),
                (Y::Margin, down(144.0)),
                shadow,
                (216.0, 216.0),
            ),
            // Aligned left and top: the effects' box at the margins (case 03).
            (
                (X::Margin, align(H::Left)),
                (Y::Margin, valign(V::Top)),
                shadow,
                (84.0, 78.0),
            ),
            // The box aligned right and bottom (the frame at 528 - 20 - 100 and
            // 728 - 18 - 50), and centred on the page (at 238 + 4 and 363 + 6).
            (
                (X::Margin, align(H::Right)),
                (Y::Margin, valign(V::Bottom)),
                uneven,
                (408.0, 660.0),
            ),
            (
                (X::Page, align(H::Center)),
                (Y::Page, valign(V::Center)),
                uneven,
                (242.0, 369.0),
            ),
            // Against a character (150) and a paragraph (280), aligned right and taken for
            // the top; centred on the character and aligned to the bottom of the line (320).
            (
                (X::Character, align(H::Right)),
                (Y::Paragraph, valign(V::Center)),
                uneven,
                (30.0, 286.0),
            ),
            (
                (X::Character, align(H::Center)),
                (Y::Line, valign(V::Bottom)),
                uneven,
                (92.0, 252.0),
            ),
        ];
        for (across, vertical, effects, expected) in cases {
            assert_eq!(
                at(across, vertical, effects),
                expected,
                "{across:?} {vertical:?} {effects:?}"
            );
        }
    }

    /// An empty document in the compatibility mode `mode`.
    fn in_mode(mode: CompatMode) -> Document {
        Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode))
    }

    /// A document in the compatibility mode `mode` and what an object of it shows, a picture in
    /// `format` turned by `rotation` degrees.
    fn turned_picture(
        mode: CompatMode,
        format: ImageFormat,
        rotation: f64,
    ) -> (Document, ObjectContent) {
        let mut document = in_mode(mode);
        let image = document.add_image(ImageData::new(format, &b"not read here"[..]));
        let picture = crate::ir::Picture::new(image).with_rotation(rotation);
        (document, ObjectContent::Picture(picture))
    }

    /// `left`, `top`, `right` and `bottom` as insets.
    fn insets([left, top, right, bottom]: [f64; 4]) -> Insets {
        Insets::default()
            .with_left(Pt(left))
            .with_top(Pt(top))
            .with_right(Pt(right))
            .with_bottom(Pt(bottom))
    }

    #[test]
    fn a_picture_turned_by_a_quarter_takes_the_room_of_its_turned_frame() {
        // The frame of 60 by 30 turned about its middle is 30 by 60: it ends 15 inside the
        // upright one at the left and right and reaches 15 past it above and below. The
        // effects lie around it (`E-picture-turned` cases 08, 15 and 16).
        const UPRIGHT: [f64; 4] = [1.0, 2.0, 3.0, 4.0];
        const TURNED: [f64; 4] = [-14.0, 17.0, -12.0, 19.0];
        let past = |(document, content): &(Document, ObjectContent), size: (f64, f64)| {
            let shown = (content, Size::new(Pt(size.0), Pt(size.1)));
            let room = room_past_frame(document, shown, insets(UPRIGHT));
            [room.left(), room.top(), room.right(), room.bottom()].map(|side| side.0)
        };
        let png = |rotation| turned_picture(CompatMode::Word2013, ImageFormat::Png, rotation);
        for rotation in [45.0, 90.0, 134.9, 225.0, 270.0, 314.9, 450.0, -90.0, -135.0] {
            let picture = png(rotation);
            assert_eq!(past(&picture, (60.0, 30.0)), TURNED, "{rotation}");
            let high = past(&picture, (30.0, 60.0));
            assert_eq!(high, [16.0, -13.0, 18.0, -11.0], "{rotation}");
            assert_eq!(past(&picture, (30.0, 30.0)), UPRIGHT, "{rotation}");
        }
        for rotation in [0.0, 30.0, 44.9, 135.0, 180.0, 224.9, 315.0, 360.0, -44.9] {
            let upright = past(&png(rotation), (60.0, 30.0));
            assert_eq!(upright, UPRIGHT, "{rotation}");
        }
        let shape = ObjectContent::Shape(Shape::new(ShapeGeometry::Rectangle));
        let shape = (in_mode(CompatMode::Word2013), shape);
        assert_eq!(past(&shape, (60.0, 30.0)), UPRIGHT);
        // The frame turns in Word 2010's mode too, not in older ones.
        for (mode, expected) in [
            (CompatMode::Word2010, TURNED),
            (CompatMode::Word2007, UPRIGHT),
            (CompatMode::Word2003, UPRIGHT),
        ] {
            let picture = turned_picture(mode, ImageFormat::Png, 90.0);
            assert_eq!(past(&picture, (60.0, 30.0)), expected, "{mode:?}");
        }
        // A picture has the room of what is drawn: the grey box of a format no PDF takes is
        // drawn turned, EMF and WMF pictures are not.
        for (format, expected) in [
            (ImageFormat::Jpeg, TURNED),
            (ImageFormat::Other("gif".into()), TURNED),
            (ImageFormat::Emf, UPRIGHT),
            (ImageFormat::Wmf, UPRIGHT),
        ] {
            for rotation in [90.0, -90.0] {
                let picture = turned_picture(CompatMode::Word2013, format.clone(), rotation);
                let room = past(&picture, (60.0, 30.0));
                assert_eq!(room, expected, "{format:?} {rotation}");
            }
        }
    }

    #[test]
    fn a_turned_frame_past_the_room_of_the_upright_one_is_noticed() {
        // A frame of 60 by 30 turned by a quarter reaches 15 past the upright one above and
        // below, one of 30 by 60 at the left and right, and effects up to 1.5 pt short of that
        // hold it.
        let (wide, high) = ((60.0, 30.0), (30.0, 60.0));
        let png = ImageFormat::Png;
        for (mode, format, rotation, size, room, expected) in [
            (CompatMode::Word2007, &png, 90.0, wide, [0.0; 4], true),
            (CompatMode::Word2003, &png, -90.0, wide, [0.0; 4], true),
            (CompatMode::Word2007, &png, 60.0, high, [0.0; 4], true),
            (CompatMode::Word2007, &png, 30.0, wide, [0.0; 4], false),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                (30.0, 30.0),
                [0.0; 4],
                false,
            ),
            // At one side, and just short of it.
            (
                CompatMode::Word2007,
                &png,
                90.0,
                wide,
                [0.0, 13.6, 0.0, 13.6],
                false,
            ),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                wide,
                [0.0, 13.4, 0.0, 15.0],
                true,
            ),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                wide,
                [0.0, 15.0, 0.0, 13.4],
                true,
            ),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                high,
                [13.6, 0.0, 13.6, 0.0],
                false,
            ),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                high,
                [13.4, 0.0, 15.0, 0.0],
                true,
            ),
            (
                CompatMode::Word2007,
                &png,
                90.0,
                high,
                [15.0, 0.0, 13.4, 0.0],
                true,
            ),
            // One that has the room of its turned frame, whatever effects take of it.
            (CompatMode::Word2010, &png, 90.0, wide, [-20.0; 4], false),
            // One that is drawn upright.
            (
                CompatMode::Word2007,
                &ImageFormat::Emf,
                90.0,
                wide,
                [0.0; 4],
                false,
            ),
        ] {
            let (document, content) = turned_picture(mode, format.clone(), rotation);
            let shown = (&content, Size::new(Pt(size.0), Pt(size.1)));
            assert_eq!(
                turned_past_room(&document, shown, insets(room)),
                expected,
                "{mode:?} {format:?} {rotation} {size:?} {room:?}"
            );
        }
    }

    #[test]
    fn an_alignment_places_the_turned_frame_of_a_picture_and_an_offset_the_upright_one() {
        use crate::ir::{HorizontalAnchor, Picture, VerticalAnchor};

        // A picture of 100 x 50 turned by a quarter, its turned frame 50 x 100, with a shadow
        // of 4 pt at the left, 6 above, 20 at the right and 18 below, on the page of
        // `floating_objects_go_where_their_references_and_placements_say`. The offset places
        // the upright frame (`E-picture-turned` case 01).
        let mut document = in_mode(CompatMode::Word2013);
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let page = PageBox {
            width: 600.0,
            height: 800.0,
            margins: [72.0, 72.0, 528.0, 728.0],
            column: [72.0, 528.0],
            odd: true,
        };
        let at = |across: HorizontalPlacement, down: VerticalPlacement| {
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image).with_rotation(90.0)),
                Size::new(Pt(100.0), Pt(50.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(across),
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Margin)
                    .with_placement(down),
            )
            .with_effect_extent(
                Insets::default()
                    .with_left(Pt(4.0))
                    .with_top(Pt(6.0))
                    .with_right(Pt(20.0))
                    .with_bottom(Pt(18.0)),
            );
            let object = (&object, object.size());
            float_position(&document, object, &page, (150.0, (300.0, 320.0), 280.0))
        };
        let offset = Pt(144.0);
        assert_eq!(
            at(
                HorizontalPlacement::Offset(offset),
                VerticalPlacement::Offset(offset)
            ),
            (216.0, 216.0)
        );
        // The turned frame from 76 across and 78 down, its middle at 101 and 128.
        assert_eq!(
            at(
                HorizontalPlacement::Align(AnchorHorizontalAlign::Left),
                VerticalPlacement::Align(AnchorVerticalAlign::Top)
            ),
            (51.0, 103.0)
        );
        // It ends at 508 across and 710 down, its middle at 483 and 660.
        assert_eq!(
            at(
                HorizontalPlacement::Align(AnchorHorizontalAlign::Right),
                VerticalPlacement::Align(AnchorVerticalAlign::Bottom)
            ),
            (433.0, 635.0)
        );
        // The box of the shadow, 74 x 124, from 263 and 338: the frame's middle at 292 and 394.
        assert_eq!(
            at(
                HorizontalPlacement::Align(AnchorHorizontalAlign::Center),
                VerticalPlacement::Align(AnchorVerticalAlign::Center)
            ),
            (242.0, 369.0)
        );
    }

    #[test]
    fn floats_stack_behind_and_in_front_of_the_rest_by_their_place() {
        let rect = |x: f64| DisplayItem::Rect {
            at: Point {
                x: Pt(x),
                y: Pt(0.0),
            },
            width: Pt(1.0),
            height: Pt(1.0),
            color: Color::BLACK,
        };
        let float = |behind, z_order, x| Float {
            behind,
            z_order,
            top: Pt(0.0),
            bottom: Pt(1.0),
            items: vec![rect(x)],
        };
        let floats = vec![
            float(false, 5, 1.0),
            float(true, 9, 2.0),
            float(false, 2, 3.0),
            float(true, 1, 4.0),
            float(false, 5, 5.0),
        ];
        let stacked = stack(vec![rect(0.0)], floats);
        let order: Vec<f64> = stacked
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect { at, .. } => Some(at.x.0),
                _ => None,
            })
            .collect();
        // Behind: z 1, then 9; the rest; in front: z 2, then the two of z 5 as they came.
        assert_eq!(order, [4.0, 2.0, 0.0, 3.0, 1.0, 5.0]);
        assert_eq!(stack(vec![rect(0.0)], Vec::new()), vec![rect(0.0)]);
    }

    /// The display list of a paragraph of the inlines `make` gives for run styles made
    /// from the test font at 10 pt by `styles`, laid out 100 pt wide at the page's
    /// point 50, 20.
    fn painted(
        styles: &[RunStyle],
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, usize) {
        let (items, report) = painted_with(vec![minimal()], styles, make);
        (items, report.len())
    }

    /// [`painted`] with the fonts `fonts`, and the whole report.
    fn painted_with(
        fonts: Vec<Vec<u8>>,
        styles: &[RunStyle],
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, LayoutReport) {
        painted_in(crate::ir::DocumentSettings::default(), fonts, styles, make)
    }

    /// [`painted_with`] laid out `width` wide, its leaders on the budget `leaders`.
    fn painted_on(
        width: Pt,
        leaders: &mut LeaderBudget,
        fonts: Vec<Vec<u8>>,
        styles: &[RunStyle],
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, LayoutReport) {
        let settings = crate::ir::DocumentSettings::default();
        painted_as(settings, (width, None), leaders, fonts, styles, make)
    }

    /// [`painted_with`] in a document with `settings`.
    fn painted_in(
        settings: crate::ir::DocumentSettings,
        fonts: Vec<Vec<u8>>,
        styles: &[RunStyle],
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, LayoutReport) {
        painted_item(settings, fonts, styles, None, make)
    }

    /// [`painted_in`] with the text `label` as the paragraph's list label, in the first style
    /// and with a tab after it.
    fn painted_item(
        settings: crate::ir::DocumentSettings,
        fonts: Vec<Vec<u8>>,
        styles: &[RunStyle],
        label: Option<&str>,
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, LayoutReport) {
        let mut leaders = LeaderBudget::default();
        painted_as(
            settings,
            (Pt(100.0), label),
            &mut leaders,
            fonts,
            styles,
            make,
        )
    }

    /// [`painted_item`] and [`painted_on`] in one.
    fn painted_as(
        settings: crate::ir::DocumentSettings,
        (width, label): (Pt, Option<&str>),
        leaders: &mut LeaderBudget,
        fonts: Vec<Vec<u8>>,
        styles: &[RunStyle],
        make: impl Fn(&[crate::ir::RunStyleId], &mut Document) -> (ParagraphProps, Vec<Inline>),
    ) -> (Vec<DisplayItem>, LayoutReport) {
        let book = book(fonts);
        let mut document = Document::new(settings);
        let ids: Vec<_> = styles
            .iter()
            .map(|style| {
                document.add_run_style(
                    style
                        .clone()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(10.0)),
                )
            })
            .collect();
        let (props, inlines) = make(&ids, &mut document);
        let mark = ids.first().copied().expect("a style");
        let paragraph = Paragraph::new(mark).with_props(props).with_inlines(inlines);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let label = label.map(|text| Label {
            text: text.into(),
            style: mark,
            suffix: Suffix::Tab,
            alignment: LevelAlignment::Start,
        });
        let layout = lay_out_with(
            &document,
            (&paragraph, label.as_ref()),
            width,
            (&mut fonts, &mut shaper),
            &location,
            None,
        );
        let mut painting = Painting {
            document: &document,
            paragraph: &paragraph,
            layout: &layout,
            fonts: &mut fonts,
            location: &location,
            background: None,
            leaders,
            page: None,
            floats: Vec::new(),
            exclusions: None,
            bar_reach: (0.0, 0.0),
        };
        let mut items = Vec::new();
        let origin = Point {
            x: Pt(50.0),
            y: Pt(20.0),
        };
        painting.paint(0..layout.lines.len(), origin, &mut items);
        (items, fonts.into_report())
    }

    /// The glyph runs of `items`, those of leaders where they stand among them.
    fn glyph_runs(items: &[DisplayItem]) -> Vec<GlyphItem> {
        items
            .iter()
            .flat_map(|item| match item {
                DisplayItem::Glyphs(glyphs) => vec![glyphs.clone()],
                DisplayItem::Leader(leader) => leader.runs(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The filled rectangles of `items`: top left corner, width, height and colour.
    fn rects(items: &[DisplayItem]) -> Vec<(Point, Pt, Pt, Color)> {
        items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at,
                    width,
                    height,
                    color,
                } => Some((*at, *width, *height, *color)),
                _ => None,
            })
            .collect()
    }

    /// A tab to 40 pt with `leader`, after an `A`.
    fn leader_paragraph(
        ids: &[crate::ir::RunStyleId],
        leader: TabLeader,
        tab_style: usize,
    ) -> (ParagraphProps, Vec<Inline>) {
        let style = ids.first().copied().expect("a style");
        let tab = ids.get(tab_style).copied().expect("a style");
        let props = ParagraphProps::default().with_tabs([TabStop::default()
            .with_position(Pt(40.0))
            .with_kind(TabKind::Start)
            .with_leader(leader)]);
        (props, vec![Inline::text("A", style), Inline::tab(tab)])
    }

    /// The dots of the leader drawn in `items`, without the spaces around it.
    fn dots_of(items: &[DisplayItem]) -> GlyphItem {
        glyph_runs(items)
            .into_iter()
            .find(|run| run.clusters.iter().all(|c| c.text == "."))
            .unwrap_or_else(|| panic!("no leader: {items:?}"))
            .clone()
    }

    #[test]
    fn a_leader_stands_for_its_characters_in_the_pdf_s_text() {
        // Word's PDF text of a leader is the characters it is drawn with: E-tab-leader's
        // reference reads "....." for a dot leader and "-----" for a hyphen leader. The
        // test font has neither character; copies of it with each stand in.
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let hyphens = renamed(with_hyphen(minimal()), "Officewright Dash");
        for (leader, character, absolute) in [
            (TabLeader::Dot, ".", false),
            (TabLeader::Hyphen, "-", false),
            // So it is with an absolute position tab.
            (TabLeader::Dot, ".", true),
        ] {
            let fonts = vec![minimal(), dots.clone(), hyphens.clone()];
            let (items, _) = painted_with(fonts, &[RunStyle::default()], |ids, _| {
                let (props, mut inlines) = leader_paragraph(ids, leader, 0);
                if absolute {
                    let tab = PositionTab::default()
                        .with_alignment(PositionTabAlignment::End)
                        .with_leader(leader);
                    let style = ids.first().copied().expect("a style");
                    inlines.pop();
                    inlines.push(Inline::position_tab(tab, style));
                }
                (props, inlines)
            });
            let runs = glyph_runs(&items);
            let leader_run = runs
                .iter()
                .find(|run| run.clusters.iter().all(|c| c.text == character))
                .unwrap_or_else(|| panic!("no leader of {character:?}: {runs:?}"));
            let glyphs: usize = leader_run.clusters.iter().map(|c| c.glyphs.len()).sum();
            assert!(glyphs > 2, "{leader_run:?}");
            assert_eq!(glyphs, leader_run.clusters.len());
            // No run stands for the tab.
            assert!(
                runs.iter()
                    .flat_map(|run| &run.clusters)
                    .all(|c| c.text != "\t")
            );
        }
    }

    #[test]
    fn the_missing_glyph_shape_of_east_asian_text_fills_its_cell() {
        // The shape is half an em wide: stretched to twice its width, the shapes stand edge to
        // edge, so that the text of the PDF has no gaps, which would read as spaces.
        let marked = RunStyle::default()
            .with_size(Pt(10.0))
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let narrow = marked.clone().with_scale(50);
        let (items, _) = painted(&[marked, narrow], |ids, _| {
            let inlines = vec![Inline::text("中中", ids[0]), Inline::text("中中", ids[1])];
            (ParagraphProps::default(), inlines)
        });
        let runs = glyph_runs(&items);
        assert_eq!(runs.len(), 2, "{items:?}");
        for (run, scale) in runs.iter().zip([2.0, 1.0]) {
            assert_eq!(run.h_scale, scale);
            let xs: Vec<f64> = run
                .clusters
                .iter()
                .flat_map(|cluster| &cluster.glyphs)
                .map(|glyph| glyph.x.0)
                .collect();
            assert_eq!(xs, [0.0, 5.0 * scale]);
        }
        // The highlight covers the cells' line.
        let boxes = rects(&items);
        assert!(!boxes.is_empty(), "{items:?}");
        for (_, _, height, _) in boxes {
            assert!((height.0 - 12.96875).abs() < 1e-9, "{height:?}");
        }
    }

    #[test]
    fn a_raised_missing_glyph_shape_fills_the_cell_of_its_own_size() {
        // The size, 60 %, the rise and the drop are those the font that draws the shape
        // recommends, as for its letters; the shape is as wide as its cell at that size.
        let size = RunStyle::default().with_size(Pt(10.0));
        let raised = size.clone().with_vertical(VerticalPosition::Superscript);
        let lowered = size.clone().with_vertical(VerticalPosition::Subscript);
        let (items, _) = painted(&[size, raised, lowered], |ids, _| {
            let inlines = ids.iter().map(|&id| Inline::text("中中", id)).collect();
            (ParagraphProps::default(), inlines)
        });
        let runs = glyph_runs(&items);
        assert_eq!(runs.len(), 3, "{items:?}");
        let baseline = runs[0].origin.y.0;
        for (run, (size, rise)) in runs.iter().zip([(10.0, 0.0), (6.0, 3.5), (6.0, -1.0)]) {
            assert_eq!((run.size, run.h_scale), (Pt(size), 2.0));
            let shift = baseline - run.origin.y.0;
            assert!((shift - rise).abs() < 1e-9, "{shift}: {run:?}");
            let xs: Vec<f64> = run
                .clusters
                .iter()
                .flat_map(|cluster| &cluster.glyphs)
                .map(|glyph| glyph.x.0)
                .collect();
            assert_eq!(xs, [0.0, size]);
        }
    }

    #[test]
    fn a_stretched_missing_glyph_shape_keeps_letter_spacing_and_bold() {
        // At 10 pt a cell is 10 pt wide, 5 pt at half the width: the letter spacing comes
        // after it, whatever the scale, and bold changes neither.
        let spaced = RunStyle::default()
            .with_size(Pt(10.0))
            .with_letter_spacing(Pt(3.0));
        for (style, scale, second) in [
            (spaced.clone(), 2.0, 13.0),
            (spaced.clone().with_scale(50), 1.0, 8.0),
            (spaced.clone().with_bold(true), 2.0, 13.0),
        ] {
            let (items, _) = painted(std::slice::from_ref(&style), |ids, _| {
                let inlines = vec![Inline::text("中中", ids[0])];
                (ParagraphProps::default(), inlines)
            });
            let runs = glyph_runs(&items);
            assert_eq!(runs.len(), 1, "{items:?}");
            assert_eq!(runs[0].h_scale, scale);
            assert_eq!(runs[0].synthetic_bold, style.bold());
            let xs: Vec<f64> = runs[0]
                .clusters
                .iter()
                .flat_map(|cluster| &cluster.glyphs)
                .map(|glyph| glyph.x.0)
                .collect();
            assert_eq!(xs, [0.0, second]);
        }
    }

    #[test]
    fn a_leader_falls_back_to_a_font_with_its_character_and_takes_the_tab_s_scale() {
        // The test font has no period; its copy "Officewright Dots" has one instead of
        // `A`, with `A`'s glyph 2.
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let leader_of = |tab_style: usize| {
            let plain = RunStyle::default();
            let narrow = RunStyle::default().with_scale(50);
            let (items, report) =
                painted_with(vec![minimal(), dots.clone()], &[plain, narrow], |ids, _| {
                    leader_paragraph(ids, TabLeader::Dot, tab_style)
                });
            (dots_of(&items), report)
        };
        let (full, report) = leader_of(0);
        let (half, _) = leader_of(1);
        for leader in [&full, &half] {
            // Each glyph stands for a period, as Word's PDF text has the leader's dots.
            assert!(
                leader
                    .clusters
                    .iter()
                    .all(|c| c.text == "." && c.glyphs.len() == 1)
            );
            let glyphs: Vec<&DrawnGlyph> = leader.clusters.iter().flat_map(|c| &c.glyphs).collect();
            assert!(glyphs.len() > 2, "{leader:?}");
            assert!(glyphs.iter().all(|glyph| glyph.glyph == GlyphId::new(2)));
        }
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.kind() == ReportKind::FontSubstituted
                    && entry.message().contains("Officewright Dots")),
            "{report:?}"
        );
        // At half width the glyphs are drawn narrower and twice as close together.
        let step = |leader: &GlyphItem| {
            let glyphs: Vec<f64> = leader
                .clusters
                .iter()
                .flat_map(|c| &c.glyphs)
                .map(|glyph| glyph.x.0)
                .collect();
            glyphs.get(1).copied().unwrap_or_default() - glyphs.first().copied().unwrap_or_default()
        };
        assert_eq!((full.h_scale, half.h_scale), (1.0, 0.5));
        assert!(step(&full) > 0.0);
        assert!((step(&half) - step(&full) / 2.0).abs() < 1e-9);
        // The glyphs stand on the page's grid of their pitch, 3 pt here, of which the stop,
        // 40 pt from the column's start at 50, is a multiple: so the last ends at it.
        let last = half
            .clusters
            .iter()
            .flat_map(|c| &c.glyphs)
            .last()
            .expect("a glyph");
        assert!((half.origin.x.0 + last.x.0 + step(&half) - 90.0).abs() < 1e-9);
    }

    #[test]
    fn a_leader_has_a_glyph_for_each_cell_of_the_grid_inside_its_tab() {
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let (items, _) = painted_with(vec![minimal(), dots], &[RunStyle::default()], |ids, _| {
            leader_paragraph(ids, TabLeader::Dot, 0)
        });
        let leader = items.iter().find_map(|item| match item {
            DisplayItem::Leader(leader) => Some(leader.clone()),
            _ => None,
        });
        let leader = leader.expect("a leader");
        assert_eq!(leader.pitch, 6.0);
        // The most glyphs a tab of `width` can have, and where they start and how many they
        // are where it stands at `x`.
        let at = |x: f64, width: f64| {
            let mut leader = leader.clone();
            (leader.run.origin.x, leader.width) = (Pt(x), Pt(width));
            let glyphs = leader.glyphs();
            let glyphs = glyphs.map(|run| (run.origin.x.0, run.clusters.len()));
            (leader.most(), glyphs)
        };
        assert_eq!(at(24.0, 12.0), (2, Some((24.0, 2))));
        assert_eq!(at(24.1, 12.0), (2, Some((30.0, 1))));
        assert_eq!(at(25.0, 10.0), (1, None));
        // The spaces beside it are those of where it stands: none before a leader that
        // starts where the tab does, one after a leader that ends short of the tab's end.
        let spaces = |x: f64| {
            let mut leader = leader.clone();
            (leader.run.origin.x, leader.width) = (Pt(x), Pt(14.0));
            let runs = leader.runs();
            runs.iter()
                .filter(|run| run.clusters.iter().all(|c| c.text == " "))
                .map(|run| run.origin.x.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(spaces(24.0), [36.0]);
        assert_eq!(spaces(22.0), [22.0]);
        assert_eq!(spaces(23.0), [23.0, 36.0]);
        // A tab that misses a cell by less than the rounding of its place holds it.
        let past = 24.0 + 0.5 * EPSILON;
        assert_eq!(at(past, 12.0 - 0.9 * EPSILON), (2, Some((24.0, 2))));
    }

    #[test]
    fn a_leader_of_too_many_glyphs_is_a_line_and_reported() {
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        // The leaders of tabs to `stops` in `style`, by the glyphs of each or none for a
        // line, what is left of a budget of `left`, and whether the report names a line.
        let leaders = |stops: &[f64], style: RunStyle, left: usize| {
            let mut budget = LeaderBudget { left };
            let fonts = vec![minimal(), dots.clone()];
            let (items, report) = painted_on(Pt(1000.0), &mut budget, fonts, &[style], |ids, _| {
                let style = ids.first().copied().expect("a style");
                let tabs = stops.iter().map(|&stop| {
                    TabStop::default()
                        .with_position(Pt(stop))
                        .with_kind(TabKind::Start)
                        .with_leader(TabLeader::Dot)
                });
                let props = ParagraphProps::default().with_tabs(tabs);
                (props, stops.iter().map(|_| Inline::tab(style)).collect())
            });
            let drawn: Vec<Option<usize>> = items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Leader(leader) => Some(leader.glyphs().map(|r| r.clusters.len())),
                    DisplayItem::Line(_) => Some(None),
                    _ => None,
                })
                .collect();
            let reported = report.entries().iter().any(|entry| {
                entry.kind() == ReportKind::FeatureUnsupported
                    && entry.message().contains("is drawn as a line")
            });
            (drawn, budget.left, reported)
        };
        // A period is 6 pt wide, so a tab of 60 pt has ten at most, and nine from 50 pt on.
        let plain = RunStyle::default();
        let two = [60.0, 120.0];
        assert_eq!(
            leaders(&two, plain.clone(), 20),
            (vec![Some(9), Some(9)], 0, false)
        );
        assert_eq!(leaders(&two, plain, 19), (vec![Some(9), None], 9, true));
        // At a character scale of 2 % it is 0.12 pt wide, the finest pitch there is: a tab
        // of 480 pt has 4,000 at most, one of 492 pt more than a leader is drawn with.
        let fine = RunStyle::default().with_scale(2);
        let all = MAX_RUN_LEADER_GLYPHS;
        assert_eq!(
            leaders(&[480.0], fine.clone(), all),
            (vec![Some(3999)], all - 4000, false)
        );
        assert_eq!(leaders(&[492.0], fine, all), (vec![None], all, true));
        // The superscript's 1 % is less than half of that pitch, which rounds to nothing.
        let finest = RunStyle::default()
            .with_scale(1)
            .with_vertical(VerticalPosition::Superscript);
        assert_eq!(leaders(&[60.0], finest, all), (vec![None], all, true));
    }

    #[test]
    fn a_superscript_tab_draws_its_leader_at_the_superscript_s_size_and_height() {
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let plain = RunStyle::default();
        let raised = RunStyle::default().with_vertical(VerticalPosition::Superscript);
        let (items, _) = painted_with(vec![minimal(), dots], &[plain, raised], |ids, _| {
            leader_paragraph(ids, TabLeader::Dot, 1)
        });
        let runs = glyph_runs(&items);
        let (text, leader) = (runs.first().expect("the text"), dots_of(&items));
        // At 60 % of 10 pt, the size the test font recommends, and 3.5 pt above the
        // baseline, the rise of its superscripts at 10 pt.
        assert_eq!(leader.size, Pt(6.0));
        assert!((text.origin.y.0 - leader.origin.y.0 - 3.5).abs() < 1e-9);
    }

    #[test]
    fn a_tab_has_its_style_s_highlight_and_its_leader_the_colour_on_it() {
        // On black paragraph shading, a leader in the automatic colour is white, as
        // text is; a highlighted tab has its highlight behind it.
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let plain = RunStyle::default();
        let highlighted = RunStyle::default().with_highlight(Some(Color::rgb(255, 255, 0)));
        let shaded = |ids: &[crate::ir::RunStyleId], tab: usize| {
            let (props, inlines) = leader_paragraph(ids, TabLeader::Dot, tab);
            let props = props.with_shading(Some(
                Shading::default().with_fill(ColorValue::Rgb(Color::BLACK)),
            ));
            (props, inlines)
        };
        let fonts = || vec![minimal(), dots.clone()];
        let (items, _) = painted_with(fonts(), &[plain.clone(), highlighted.clone()], |ids, _| {
            shaded(ids, 0)
        });
        let runs = glyph_runs(&items);
        // The letter, and the leader with the space before it.
        assert!(runs.len() == 3, "{items:?}");
        assert!(runs.iter().all(|run| run.color == Color::WHITE), "{runs:?}");
        // Highlighted: a yellow box from the end of `A` to the stop, and black dots on it.
        let (items, _) = painted_with(fonts(), &[plain, highlighted], |ids, _| shaded(ids, 1));
        let yellow: Vec<_> = rects(&items)
            .into_iter()
            .filter(|rect| rect.3 == Color::rgb(255, 255, 0))
            .collect();
        let [(at, width, _, _)] = yellow.as_slice() else {
            panic!("{items:?}");
        };
        assert!((at.x.0 + width.0 - 90.0).abs() < 1e-9, "{at:?} {width:?}");
        assert_eq!(dots_of(&items).color, Color::BLACK);
    }

    #[test]
    fn a_leader_has_a_space_on_each_side_where_it_does_not_reach_the_text() {
        // Word draws a space where the tab starts and one where the leader ends, unless the
        // leader starts or ends there (#524): in E-tab-leader's case 07 the hyphens end at
        // the text and read as one word with it, and in generated/cv-en-leaders a gap of
        // 0.15 pt parts them. The dots here are 6 pt wide, in cells from the page's edge,
        // and the column starts at 50, so the tab starts at 56 after an `A`, and at 60 with
        // an indent of 4 pt.
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let drawn = |indent: f64, stop: f64| {
            let (items, _) = painted_with(
                vec![minimal(), dots.clone()],
                &[RunStyle::default()],
                |ids, _| {
                    let style = ids.first().copied().expect("a style");
                    let props = ParagraphProps::default()
                        .with_indent(crate::ir::Indent::default().with_start(Pt(indent)))
                        .with_tabs([TabStop::default()
                            .with_position(Pt(stop))
                            .with_kind(TabKind::Start)
                            .with_leader(TabLeader::Dot)]);
                    (props, vec![Inline::text("A", style), Inline::tab(style)])
                },
            );
            glyph_runs(&items)
                .into_iter()
                .skip(1)
                .map(|run| {
                    let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                    (text, (run.origin.x.0 * 100.0).round() / 100.0)
                })
                .collect::<Vec<_>>()
        };
        let run = |text: &str, x: f64| (text.to_owned(), x);
        // From 56 to 90: the leader starts at 60 and ends at the stop.
        assert_eq!(drawn(0.0, 40.0), [run(" ", 56.0), run(".....", 60.0)]);
        // From 60: it starts where the tab does.
        assert_eq!(drawn(4.0, 40.0), [run(".....", 60.0)]);
        // To 90.05, nearer to 90 than to the next 1/600 in, and to 90.15.
        assert_eq!(drawn(4.0, 40.05), [run(".....", 60.0)]);
        assert_eq!(drawn(4.0, 40.15), [run(".....", 60.0), run(" ", 90.0)]);
        assert_eq!(
            drawn(0.0, 43.0),
            [run(" ", 56.0), run(".....", 60.0), run(" ", 90.0)]
        );
        // A font whose space cannot be subset draws its leader without them: with glyph 2
        // damaged, the glyph before it, the space, cannot be either (#217). Nothing is
        // drawn for the space, so nothing is reported, neither here nor where the tab is
        // too short for a glyph of the leader: to 58, 2 pt after the `A`.
        let damaged = renamed(
            with_damaged_glyph(with_middle_dot(minimal()), 2),
            "Officewright Dots",
        );
        for (stop, expected) in [(43.0, 2), (8.0, 1)] {
            let (items, report) = painted_with(
                vec![minimal(), damaged.clone()],
                &[RunStyle::default()],
                |ids, _| {
                    let style = ids.first().copied().expect("a style");
                    let props = ParagraphProps::default().with_tabs([TabStop::default()
                        .with_position(Pt(stop))
                        .with_kind(TabKind::Start)
                        .with_leader(TabLeader::MiddleDot)]);
                    (props, vec![Inline::text("A", style), Inline::tab(style)])
                },
            );
            let runs = glyph_runs(&items);
            assert_eq!(runs.len(), expected, "{stop}: {runs:?}");
            assert!(
                runs.iter()
                    .skip(1)
                    .flat_map(|run| &run.clusters)
                    .all(|c| c.text == "\u{B7}"),
                "{stop}: {runs:?}"
            );
            assert!(
                report
                    .iter()
                    .all(|entry| entry.kind() != ReportKind::FontEmbedding),
                "{stop}: {report:?}"
            );
        }
    }

    #[test]
    fn a_superscript_rises_no_further_than_its_font_recommends() {
        // The test font with superscripts of 0.6 of the size, raised by 0.35 and by 0.1 of
        // it, and subscripts of 0.6 of the size, lowered by 0.05. At 10 pt the text beside
        // them leaves room for 3.5 pt up and 1 pt down: the first takes it all, the others
        // keep to the font's 1 and 0.5 pt (a hypothesis for superscripts).
        use crate::testing::patched;
        let shift = |raised: i16, vertical: VerticalPosition| {
            let font = patched(minimal(), b"OS/2", 24, &raised.to_be_bytes());
            let font = patched(font, b"OS/2", 16, &50i16.to_be_bytes());
            let plain = RunStyle::default();
            let moved = plain.clone().with_vertical(vertical);
            let (items, _) = painted_with(vec![font], &[plain, moved], |ids, _| {
                let style = |index: usize| ids.get(index).copied().expect("a style");
                (
                    ParagraphProps::default(),
                    vec![Inline::text("A", style(0)), Inline::text("A", style(1))],
                )
            });
            let runs = glyph_runs(&items);
            let (Some(plain), Some(moved)) = (runs.first(), runs.get(1)) else {
                panic!("{items:?}");
            };
            assert_eq!(moved.size, Pt(6.0));
            plain.origin.y.0 - moved.origin.y.0
        };
        for (raised, vertical, expected) in [
            (350, VerticalPosition::Superscript, 3.5),
            (100, VerticalPosition::Superscript, 1.0),
            (100, VerticalPosition::Subscript, -0.5),
        ] {
            let found = shift(raised, vertical);
            assert!(
                (found - expected).abs() < 1e-9,
                "{raised} {vertical:?}: {found}"
            );
        }
    }

    #[test]
    fn a_superscript_separator_is_as_thick_as_its_font_s_superscript_size_makes_it() {
        // As thick as the stroke through text at the size it is drawn at, 0.6 of the run's
        // in the test font.
        let width = |vertical: VerticalPosition| {
            let style = RunStyle::default().with_vertical(vertical);
            let (items, _) = painted(&[style], |ids, _| {
                let style = ids.first().copied().expect("a style");
                (ParagraphProps::default(), vec![Inline::separator(style)])
            });
            match items.as_slice() {
                [DisplayItem::Line(line)] => line.width.0,
                _ => panic!("{items:?}"),
            }
        };
        let (plain, raised) = (
            width(VerticalPosition::Baseline),
            width(VerticalPosition::Superscript),
        );
        assert!(
            plain > 0.0 && (raised - 0.6 * plain).abs() < 1e-9,
            "{plain}, {raised}"
        );
    }

    #[test]
    fn a_highlight_covers_the_line_beside_a_raised_run() {
        // E-highlight-spacing, cases 23 and 24 (#818): the box of a run beside one raised by
        // its position is as high as the line the raised one makes taller, and so is the
        // raised one's.
        let marked = RunStyle::default().with_highlight(Some(Color::rgb(255, 255, 0)));
        let raised = marked
            .clone()
            .with_vertical(VerticalPosition::Superscript)
            .with_position(Pt(2.0));
        let (items, _) = painted(&[marked, raised], |ids, _| {
            let (plain, up) = (
                ids.first().copied().expect("a style"),
                ids.get(1).copied().expect("a style"),
            );
            (
                ParagraphProps::default(),
                vec![Inline::text("A", plain), Inline::text("A", up)],
            )
        });
        let runs = glyph_runs(&items);
        let boxes = rects(&items);
        assert_eq!((runs.len(), boxes.len()), (2, 2), "{items:?}");
        // The test font reaches 9 pt above the baseline and 2.5 below at 10 pt. The
        // raised run puts the line's top 2 pt higher, at 20, and the baseline at 31: both
        // boxes are the whole line, from 20 to 33.5.
        for (at, _, height, _) in &boxes {
            assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
            assert!((height.0 - 13.5).abs() < 1e-9, "{boxes:?}");
        }
        let (Some(low), Some(high)) = (runs.first(), runs.get(1)) else {
            panic!("runs");
        };
        assert!((low.origin.y.0 - 31.0).abs() < 1e-9, "{runs:?}");
        // Raised 2 pt by its position and 3.5 pt as a superscript.
        assert!((low.origin.y.0 - high.origin.y.0 - 5.5).abs() < 1e-9);
    }

    #[test]
    fn a_superscript_s_box_covers_its_line_beside_larger_text() {
        // A superscript's box is as high as its line, not raised with its text (#818):
        // beside a 14 pt run, which reaches 12.6 pt above the baseline and 3.5 below, from
        // 20 to 36.1.
        let superscript = RunStyle::default()
            .with_highlight(Some(Color::rgb(255, 255, 0)))
            .with_vertical(VerticalPosition::Superscript);
        let (items, _) = painted(&[RunStyle::default(), superscript], |ids, document| {
            let large = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(14.0)),
            );
            let up = ids.get(1).copied().expect("a style");
            (
                ParagraphProps::default(),
                vec![Inline::text("A", large), Inline::text("A", up)],
            )
        });
        let boxes = rects(&items);
        assert_eq!(boxes.len(), 1, "{items:?}");
        let (at, _, height, _) = boxes[0];
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 16.1).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn a_highlight_is_as_high_as_its_line_whatever_its_run_s_size() {
        // E-highlight-spacing, cases 09 to 12 (#818): the box of a 6 pt run among 11 pt ones
        // and of an 11 pt run beside one of 20 pt is as high as the line.
        let (items, _) = painted(&[RunStyle::default()], |ids, document| {
            let small = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(6.0))
                    .with_highlight(Some(Color::rgb(255, 255, 0))),
            );
            let inlines = vec![Inline::text("A", ids[0]), Inline::text("A", small)];
            (ParagraphProps::default(), inlines)
        });
        let boxes = rects(&items);
        assert_eq!(boxes.len(), 1, "{items:?}");
        // The 10 pt run sets the line, from 20 to 31.5.
        let (at, _, height, _) = boxes[0];
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 11.5).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn a_highlight_takes_the_leading_its_font_puts_above_its_text() {
        use crate::ir::LineSpacing;
        // The test font with a `hhea` line gap of 300 has a line taller than its Windows
        // one: external leading of 0.15 em, which a line puts above its text and which the
        // box takes in. A 6 pt highlighted run in the line of a 10 pt run: the box is
        // 1.5 + 9 + 2.5 pt high with the leading, and 11.5 without (`w:noLeading`). Lines
        // twice as high put the rest below the text and lines of at least 24 pt above it,
        // outside the box (`E-highlight-spacing`, cases 05 to 08).
        let tall = patched(minimal(), b"hhea", 8, &300i16.to_be_bytes());
        let (double, least) = (LineSpacing::Multiple(2.0), LineSpacing::AtLeast(Pt(24.0)));
        for (flags, line, top, height) in [
            (vec![], double, 20.0, 13.0),
            (vec![], least, 31.0, 13.0),
            (vec![CompatFlag::NoLeading], double, 20.0, 11.5),
        ] {
            let settings = crate::ir::DocumentSettings::default().with_compat_flags(flags);
            let (items, _) = painted_in(
                settings,
                vec![tall.clone()],
                &[RunStyle::default()],
                |ids, document| {
                    let small = document.add_run_style(
                        RunStyle::default()
                            .with_fonts(RunFonts::new("Officewright Test"))
                            .with_size(Pt(6.0))
                            .with_highlight(Some(Color::rgb(255, 255, 0))),
                    );
                    let inlines = vec![Inline::text("A", ids[0]), Inline::text("A", small)];
                    let spacing = crate::ir::Spacing::default().with_line(line);
                    (ParagraphProps::default().with_spacing(spacing), inlines)
                },
            );
            let boxes = rects(&items);
            assert_eq!(boxes.len(), 1, "{items:?}");
            let (at, _, box_height, _) = boxes[0];
            assert!((at.y.0 - top).abs() < 1e-9, "{top}: {boxes:?}");
            assert!((box_height.0 - height).abs() < 1e-9, "{height}: {boxes:?}");
        }
    }

    #[test]
    fn highlight_and_run_shading_fill_an_exact_line() {
        // E-highlight case 05: under exact 9 pt line spacing the highlight is cut to the
        // 9 pt line. E-highlight-tall case 04: under exact 24 pt it fills the whole line,
        // higher than its text. Run shading without a highlight does the same.
        let marked = RunStyle::default().with_highlight(Some(Color::rgb(255, 255, 0)));
        let shaded = RunStyle::default().with_shading(Some(
            Shading::default().with_fill(ColorValue::Rgb(Color::rgb(0, 0, 255))),
        ));
        for (style, exact) in [
            (marked.clone(), 9.0),
            (shaded.clone(), 9.0),
            (marked, 30.0),
            (shaded, 30.0),
        ] {
            let (items, _) = painted(&[style], |ids, _| {
                let id = ids.first().copied().expect("a style");
                (
                    ParagraphProps::default().with_spacing(
                        crate::ir::Spacing::default()
                            .with_line(crate::ir::LineSpacing::Exact(Pt(exact))),
                    ),
                    vec![Inline::text("A", id)],
                )
            });
            let boxes = rects(&items);
            assert_eq!(boxes.len(), 1, "{items:?}");
            let (at, _, height, _) = boxes[0];
            assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
            assert!((height.0 - exact).abs() < 1e-9, "{boxes:?}");
        }
    }

    #[test]
    fn a_highlight_in_a_stand_in_is_as_high_as_the_lines_of_the_font_it_stands_in_for() {
        // Text and a tab at 10 pt in the font that stands in for Georgia, whose lines Word
        // sets 1.1361 em apart: both boxes are 11.361 pt high, not the 11.5 of the face.
        let serif = with_family(minimal(), "Liberation Serif");
        let (items, _) = painted_with(vec![serif], &[RunStyle::default()], |_, document| {
            let georgia = RunStyle::default()
                .with_fonts(RunFonts::new("Georgia"))
                .with_size(Pt(10.0))
                .with_highlight(Some(Color::rgb(255, 255, 0)));
            let id = document.add_run_style(georgia);
            let inlines = vec![Inline::text("A", id), Inline::tab(id)];
            (ParagraphProps::default(), inlines)
        });
        let boxes = rects(&items);
        assert_eq!(boxes.len(), 2, "{items:?}");
        for (at, _, height, _) in &boxes {
            assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
            assert!((height.0 - 11.361).abs() < 1e-9, "{boxes:?}");
        }
    }

    /// The lines of `items`.
    fn line_items(items: &[DisplayItem]) -> Vec<&LineItem> {
        items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn pictures_take_their_effects_subscripts_drop_and_text_keeps_its_scale() {
        let plain = RunStyle::default();
        let lowered = RunStyle::default().with_vertical(VerticalPosition::Subscript);
        let narrow = RunStyle::default().with_scale(50);
        let (items, _) = painted(&[plain, lowered, narrow], |ids, document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, Vec::new()));
            let object = InlineObject::new(
                ObjectContent::Picture(crate::ir::Picture::new(image)),
                Size::new(Pt(8.0), Pt(5.0)),
            )
            .with_effect_extent(
                crate::ir::Insets::default()
                    .with_left(Pt(3.0))
                    .with_top(Pt(2.0))
                    .with_bottom(Pt(1.0)),
            );
            let inlines = vec![
                Inline::text("A", ids[0]),
                Inline::text("A", ids[1]),
                Inline::text("A", ids[2]),
                Inline::Object(object),
            ];
            (ParagraphProps::default(), inlines)
        });
        let runs = glyph_runs(&items);
        let [plain, lowered, narrow] = runs.as_slice() else {
            panic!("{items:?}");
        };
        // A subscript drops by the test font's descent at 10 pt less its descent at the
        // 6 pt it is drawn at, as Word measures them: 21 dots, 2.5 pt, and 13 dots, 1.5 pt.
        // The offset the font recommends, 0.75 pt, is 1 pt too, to the nearest half point.
        assert!((lowered.origin.y.0 - plain.origin.y.0 - 1.0).abs() < 1e-9);
        assert_eq!((plain.h_scale, narrow.h_scale), (1.0, 0.5));
        // The picture's frame, 8 by 5, inside the room its effects take: 3 to its left,
        // 2 above and 1 below, the room's bottom on the baseline.
        let picture = items
            .iter()
            .find_map(|item| match item {
                DisplayItem::Image(image) => Some(*image),
                _ => None,
            })
            .expect("a picture");
        // The room starts after the narrow `A`: 600 units of 1000 at 10 pt, at half width.
        let room_left = narrow.origin.x.0 + 3.0;
        assert!(
            (picture.at.x.0 - (room_left + 3.0)).abs() < 1e-9,
            "{picture:?} {narrow:?}"
        );
        assert!(
            (picture.at.y.0 - (plain.origin.y.0 - 8.0 + 2.0)).abs() < 1e-9,
            "{picture:?}"
        );
    }

    #[test]
    fn strikes_and_underlines_take_their_kinds_and_a_highlight_hides_shading() {
        let double = RunStyle::default().with_double_strike(true);
        let wavy = RunStyle::default()
            .with_underline(Some(Underline::default().with_kind(UnderlineKind::Wave)));
        let both = RunStyle::default()
            .with_highlight(Some(Color::rgb(255, 255, 0)))
            .with_shading(Some(
                Shading::default().with_fill(ColorValue::Rgb(Color::BLACK)),
            ));
        let (items, _) = painted(&[double, wavy, both], |ids, _| {
            let inlines = vec![
                Inline::text("A", ids[0]),
                Inline::text("A", ids[1]),
                Inline::text("A", ids[2]),
            ];
            (ParagraphProps::default(), inlines)
        });
        let lines = line_items(&items);
        let styles: Vec<LineStyle> = lines.iter().map(|line| line.style).collect();
        assert_eq!(
            styles,
            [
                LineStyle::Solid,
                LineStyle::Solid,
                LineStyle::Wavy(Pt(WAVE_SWING * 10.0))
            ],
            "{items:?}"
        );
        // The double strike's two lines, one above the other.
        assert!(lines[0].from.y.0 < lines[1].from.y.0);
        // The highlight, not the black shading, is behind the third, and its text black.
        let boxes = rects(&items);
        assert_eq!(
            boxes.iter().map(|rect| rect.3).collect::<Vec<_>>(),
            [Color::rgb(255, 255, 0)]
        );
        assert_eq!(glyph_runs(&items)[2].color, Color::BLACK);
    }

    #[test]
    fn a_label_s_strike_ends_with_it_and_a_tab_in_the_text_is_struck() {
        // `E-list-label-mark-style.docx`, case 05: Word strikes the label "A", 6 pt wide,
        // and not the tab after it, up to the text at 40 pt. A struck tab of the text is
        // struck to its end, the stop at 80 pt.
        for style in [
            RunStyle::default().with_strike(true),
            RunStyle::default().with_double_strike(true),
        ] {
            let lines = if style.double_strike() { 2 } else { 1 };
            let styles = [style, RunStyle::default()];
            let settings = crate::ir::DocumentSettings::default();
            let (items, _) =
                painted_item(settings, vec![minimal()], &styles, Some("A"), |ids, _| {
                    let stops = [40.0, 80.0].map(|at| TabStop::default().with_position(Pt(at)));
                    (
                        ParagraphProps::default().with_tabs(stops),
                        vec![Inline::text("A", ids[1]), Inline::tab(ids[0])],
                    )
                });
            let struck: Vec<_> = line_items(&items)
                .iter()
                .map(|line| (line.from.x.0, line.to.x.0))
                .collect();
            let expected = [(50.0, 56.0), (96.0, 130.0)];
            assert_eq!(struck, expected.map(|part| vec![part; lines]).concat());
        }
    }

    #[test]
    fn a_subscript_s_box_is_its_line_like_the_text_beside_it() {
        // E-highlight case 03: a subscript keeps its full size and the baseline in its line,
        // and so does its box, from the line's top at 20 to its bottom at 31.5 (ascent 9 and
        // descent 2.5 of the test font at 10 pt), not lowered with its text.
        let lowered = RunStyle::default()
            .with_vertical(VerticalPosition::Subscript)
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let (items, _) = painted(&[RunStyle::default(), lowered], |ids, _| {
            let inlines = vec![Inline::text("A", ids[0]), Inline::text("A", ids[1])];
            (ParagraphProps::default(), inlines)
        });
        let boxes = rects(&items);
        let [(at, _, height, _)] = boxes.as_slice() else {
            panic!("{items:?}");
        };
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 11.5).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn text_lowered_by_its_position_takes_the_room_below_in_its_box() {
        // Lowered 3 pt beside plain text: the line reaches 2.5 + 3 below the baseline at 29,
        // and the lowered run's box from 9 above it to 5.5 below, the whole line. A
        // hypothesis until a Word reference (#346).
        let lowered = RunStyle::default()
            .with_position(Pt(-3.0))
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let (items, _) = painted(&[RunStyle::default(), lowered], |ids, _| {
            let inlines = vec![Inline::text("A", ids[0]), Inline::text("A", ids[1])];
            (ParagraphProps::default(), inlines)
        });
        let boxes = rects(&items);
        let [(at, _, height, _)] = boxes.as_slice() else {
            panic!("{items:?}");
        };
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 14.5).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn a_highlighted_tab_s_box_is_placed_like_its_text_s() {
        // A highlighted tab's box is as high as its line (#818): in a superscript from the
        // line's top at 20 to 31.5; one raised 2 pt by its position, in a line that text
        // raised 4 pt makes taller, from 20 to 35.5.
        let superscript = RunStyle::default()
            .with_vertical(VerticalPosition::Superscript)
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let raised_tab = RunStyle::default()
            .with_position(Pt(2.0))
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let raised_text = RunStyle::default().with_position(Pt(4.0));
        let styles = [RunStyle::default(), superscript, raised_tab, raised_text];
        let boxes_of = |tab: usize, before: usize| {
            let (items, _) = painted(&styles, |ids, _| {
                let inlines = vec![
                    Inline::text("A", ids[before]),
                    Inline::tab(ids[tab]),
                    Inline::text("A", ids[0]),
                ];
                (ParagraphProps::default(), inlines)
            });
            rects(&items)
                .iter()
                .map(|(at, _, height, _)| (at.y.0, height.0))
                .collect::<Vec<_>>()
        };
        let close = |boxes: &[(f64, f64)], (top, height): (f64, f64)| matches!(boxes, [(t, h)] if (t - top).abs() < 1e-9 && (h - height).abs() < 1e-9);
        let superscript_tab = boxes_of(1, 0);
        assert!(close(&superscript_tab, (20.0, 11.5)), "{superscript_tab:?}");
        let positioned_tab = boxes_of(2, 3);
        assert!(close(&positioned_tab, (20.0, 15.5)), "{positioned_tab:?}");
    }

    #[test]
    fn a_smaller_highlighted_tab_without_a_font_reaches_as_far_as_its_line() {
        // With no font, a 6 pt tab after a 10 pt one: the line takes the 10 pt tab's 8 pt
        // above its baseline and 2 below, and so does the small tab's box, from 20 to 30.
        let (items, _) = painted_with(Vec::new(), &[RunStyle::default()], |ids, document| {
            let small = document.add_run_style(
                RunStyle::default()
                    .with_size(Pt(6.0))
                    .with_highlight(Some(Color::rgb(255, 255, 0))),
            );
            (
                ParagraphProps::default(),
                vec![Inline::tab(ids[0]), Inline::tab(small)],
            )
        });
        let boxes = rects(&items);
        let [(at, _, height, _)] = boxes.as_slice() else {
            panic!("{items:?}");
        };
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 10.0).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn a_highlighted_tab_without_a_font_reaches_as_far_as_its_line() {
        // With no font at all there is no text, but a tab still takes its room: its line
        // takes 0.8 of the size above the baseline and 0.2 below, and so does its box,
        // from 20 to 30 at 10 pt.
        let marked = RunStyle::default().with_highlight(Some(Color::rgb(255, 255, 0)));
        let (items, _) = painted_with(Vec::new(), &[marked], |ids, _| {
            (ParagraphProps::default(), vec![Inline::tab(ids[0])])
        });
        let boxes = rects(&items);
        let [(at, _, height, _)] = boxes.as_slice() else {
            panic!("{items:?}");
        };
        assert!((at.y.0 - 20.0).abs() < 1e-9, "{boxes:?}");
        assert!((height.0 - 10.0).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn at_most_256_bar_tabs_are_drawn_and_more_are_reported() {
        let (items, report) = painted_with(vec![minimal()], &[RunStyle::default()], |ids, _| {
            let bars = (0..300).map(|stop| {
                TabStop::default()
                    .with_position(Pt(f64::from(stop) / 4.0))
                    .with_kind(TabKind::Bar)
            });
            (
                ParagraphProps::default().with_tabs(bars),
                vec![Inline::text("A", ids[0])],
            )
        });
        assert_eq!(line_items(&items).len(), 256);
        assert!(
            report
                .entries()
                .iter()
                .any(|entry| entry.message().contains("bar tabs")),
            "{report:?}"
        );
    }

    #[test]
    fn bars_are_drawn_once_where_the_column_puts_them_in_the_colour_on_the_paragraph() {
        let plain = RunStyle::default();
        let (items, _) = painted(&[plain], |ids, _| {
            let bar = TabStop::default()
                .with_position(Pt(30.0))
                .with_kind(TabKind::Bar);
            let props = ParagraphProps::default()
                .with_tabs([bar, bar, bar])
                .with_shading(Some(
                    Shading::default().with_fill(ColorValue::Rgb(Color::BLACK)),
                ));
            (props, vec![Inline::text("A", ids[0])])
        });
        let bars = line_items(&items);
        let [bar] = bars.as_slice() else {
            panic!("{items:?}");
        };
        // 30 pt from the column's start edge at 50, white on the black shading.
        assert_eq!((bar.from.x, bar.to.x), (Pt(80.0), Pt(80.0)));
        assert_eq!(bar.color, Color::WHITE);
        assert_eq!(bar.from.y, Pt(20.0));
        assert_eq!(bar.width, Pt(0.14));
    }

    #[test]
    fn capitals_and_small_capitals_stand_for_the_capitals_they_draw() {
        // Word's PDF text of capitals and small capitals is the capitals it draws:
        // "HAMBURG" for "hamburg" in small capitals in E-smallcaps-15's reference, "ΆΛΛΕΣ"
        // for "Άλλες" in `w:caps` in E-greek-caps's (#768). Other text stands for what the
        // document has: text in neither, and symbols.
        let text_of = |style: RunStyle, inlines: &dyn Fn(crate::ir::RunStyleId) -> Vec<Inline>| {
            let (items, _) = painted(&[style], |ids, _| {
                (ParagraphProps::default(), inlines(ids[0]))
            });
            glyph_runs(&items)
                .iter()
                .flat_map(|run| &run.clusters)
                .map(|cluster| cluster.text.clone())
                .collect::<String>()
        };
        let text = |id| vec![Inline::text("aA\u{DF}\u{E9}a", id)];
        let small = RunStyle::default().with_small_caps(true);
        assert_eq!(text_of(small.clone(), &text), "AASS\u{C9}A");
        assert_eq!(text_of(RunStyle::default(), &text), "aA\u{DF}\u{E9}a");
        let caps = RunStyle::default().with_caps(true);
        let both = caps.clone().with_small_caps(true);
        assert_eq!(text_of(both, &text), "AASS\u{C9}A");
        assert_eq!(text_of(caps.clone(), &text), "AASS\u{C9}A");
        // A symbol is not a letter capitals change: it keeps its character.
        let symbol = |id| {
            vec![
                Inline::symbol("Officewright Test", 0x0062, id),
                Inline::text("a", id),
            ]
        };
        assert_eq!(text_of(small.clone(), &symbol), "bA");
        assert_eq!(text_of(caps.clone(), &symbol), "bA");
        // Greek in capitals, in Greek, draws ό and ο with a combining tonos as Ο, and its
        // text is what is drawn, the combining tonos left out too (#517, #732).
        let greek = |id| {
            vec![Inline::text(
                "\u{3CC}\u{3BF}\u{301}\u{3B1}\u{3B2} \u{3B3}",
                id,
            )]
        };
        let in_greek = |style: RunStyle| {
            style.with_language(crate::ir::Language::default().with_latin(Some("el-GR".into())))
        };
        assert_eq!(
            text_of(in_greek(caps), &greek),
            "\u{39F}\u{39F}\u{391}\u{392} \u{393}"
        );
        assert_eq!(
            text_of(in_greek(small), &greek),
            "\u{39F}\u{39F}\u{391}\u{392} \u{393}"
        );
    }

    #[test]
    fn a_symbol_that_is_no_character_shifts_no_text() {
        // U+D800 is no character: it is drawn as the font's code 0x00 and stands for no
        // text, and the `A` after it keeps its own.
        let plain = RunStyle::default();
        let (items, _) = painted(&[plain], |ids, _| {
            let inlines = vec![
                Inline::symbol("Officewright Test", 0xD800, ids[0]),
                Inline::text("AA", ids[0]),
            ];
            (ParagraphProps::default(), inlines)
        });
        let clusters: Vec<(Vec<GlyphId>, String)> = glyph_runs(&items)
            .iter()
            .flat_map(|run| &run.clusters)
            .map(|cluster| {
                let glyphs = cluster.glyphs.iter().map(|glyph| glyph.glyph).collect();
                (glyphs, cluster.text.clone())
            })
            .collect();
        let texts: String = clusters.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, "AA", "{clusters:?}");
        for (glyphs, text) in &clusters {
            if glyphs.contains(&GlyphId::new(2)) {
                assert_eq!(text, "A", "{clusters:?}");
            }
        }
    }

    /// The texts of the clusters of `items`' glyph runs, with their glyphs.
    fn cluster_texts(items: &[DisplayItem]) -> Vec<(Vec<GlyphId>, String)> {
        glyph_runs(items)
            .iter()
            .flat_map(|run| &run.clusters)
            .map(|cluster| {
                let glyphs = cluster.glyphs.iter().map(|glyph| glyph.glyph).collect();
                (glyphs, cluster.text.clone())
            })
            .collect()
    }

    #[test]
    fn text_in_a_symbol_font_stands_for_its_codes_in_the_pdf_s_text() {
        // #774: Word's PDF reads "A A" in a symbol font as the codes it draws it with,
        // U+F041 U+F020 U+F041 (`E-symbol-font`, case 01), and so does ours, with the same
        // glyphs: 2 for `A` and 1 for the space.
        let sym = renamed(
            crate::testing::with_symbol_cmap(minimal()),
            "Officewright Symb",
        );
        let (items, _) = painted_with(vec![minimal(), sym], &[RunStyle::default()], |_, doc| {
            let symbol = doc.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Symb"))
                    .with_size(Pt(10.0)),
            );
            (ParagraphProps::default(), vec![Inline::text("A A", symbol)])
        });
        let clusters = cluster_texts(&items);
        let expected = [
            (vec![GlyphId::new(2)], "\u{F041}"),
            (vec![GlyphId::new(1)], "\u{F020}"),
            (vec![GlyphId::new(2)], "\u{F041}"),
        ]
        .map(|(glyphs, text)| (glyphs, text.to_owned()));
        assert_eq!(clusters, expected);
    }

    #[test]
    fn a_leader_of_a_tab_in_a_symbol_font_stands_for_the_code_of_its_character() {
        // #774: Word's PDF reads the leaders of a tab in Officewright Test Symbol as the
        // codes of their characters, U+F02D for a hyphen leader (E-tab-leader-no-underscore,
        // case 04). Symb is a symbol font with a glyph at U+F02D, and none for `-`: the
        // leader is drawn from Dash, which has `-`, and stands for U+F02D. In the test font
        // and in Rais, no symbol fonts, the latter with a glyph at U+F02D, the same leader
        // stands for `-`; a dot leader in Symb, which has no glyph at U+F02E, for `.`; a
        // hyphen leader in Wingdings and in Wingdings 2, which are not installed, for U+F02D,
        // as text in them does, and a dot leader for U+F02E, which the font that stands in
        // for them, a copy of Symb named Arial, has no glyph for; and one in Verdana, which is
        // not installed either and no symbol font, for `-`, though that copy stands in for
        // it too. The space Word draws beside a leader stands for U+F020 where the leader
        // stands for a code (cases 01 and 02), and for a space where it does not.
        let sym = renamed(
            crate::testing::with_symbol_hyphen(minimal()),
            "Officewright Symb",
        );
        let raised = renamed(
            crate::testing::with_raised_hyphen(minimal()),
            "Officewright Rais",
        );
        let hyphens = renamed(with_hyphen(minimal()), "Officewright Dash");
        let dots = renamed(with_period(minimal()), "Officewright Dots");
        let arial =
            crate::testing::with_family(crate::testing::with_symbol_hyphen(minimal()), "Arial");
        for (family, leader, text) in [
            ("Officewright Symb", TabLeader::Hyphen, "\u{F02D}"),
            ("Officewright Test", TabLeader::Hyphen, "-"),
            ("Officewright Rais", TabLeader::Hyphen, "-"),
            ("Officewright Symb", TabLeader::Dot, "."),
            ("Wingdings", TabLeader::Hyphen, "\u{F02D}"),
            ("Wingdings 2", TabLeader::Hyphen, "\u{F02D}"),
            ("Wingdings", TabLeader::Dot, "\u{F02E}"),
            ("Verdana", TabLeader::Hyphen, "-"),
        ] {
            let fonts = vec![
                minimal(),
                sym.clone(),
                raised.clone(),
                hyphens.clone(),
                dots.clone(),
                arial.clone(),
            ];
            let (items, _) = painted_with(fonts, &[RunStyle::default()], |ids, doc| {
                let tab = doc.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new(family))
                        .with_size(Pt(10.0)),
                );
                let (props, mut inlines) = leader_paragraph(ids, leader, 0);
                inlines.pop();
                inlines.push(Inline::tab(tab));
                (props, inlines)
            });
            let runs = glyph_runs(&items);
            // After the letter come the leader and the spaces beside it.
            let (spaces, leaders): (Vec<_>, Vec<_>) =
                runs.iter().skip(1).partition(|run| run.clusters.len() == 1);
            let [leader] = leaders[..] else {
                panic!("not one leader in {family}: {runs:?}");
            };
            let space = if text.starts_with('\u{F02D}') || text.starts_with('\u{F02E}') {
                "\u{F020}"
            } else {
                " "
            };
            assert!(!spaces.is_empty(), "no space beside the leader: {runs:?}");
            assert!(
                spaces
                    .iter()
                    .all(|run| run.clusters.iter().all(|cluster| cluster.text == space)),
                "{family}: {spaces:?}"
            );
            assert!(leader.clusters.len() > 2, "{leader:?}");
            assert!(
                leader
                    .clusters
                    .iter()
                    .all(|cluster| cluster.text == text && cluster.glyphs.len() == 1),
                "{family}: {leader:?}"
            );
        }
    }

    #[test]
    fn glyphs_underlines_and_highlights_are_where_the_text_is() {
        let underlined = RunStyle::default()
            .with_underline(Some(Underline::default()))
            .with_highlight(Some(Color::rgb(255, 255, 0)));
        let (items, reported) = painted(&[underlined], |ids, _| {
            let style = ids.first().copied().expect("a style");
            (ParagraphProps::default(), vec![Inline::text("AA A", style)])
        });
        assert_eq!(reported, 0);
        // The highlight first, behind the text: from the ascent (9 pt) to the descent
        // (2.5 pt) of the test font, around the baseline at 20 + 9 pt.
        let [
            DisplayItem::Rect {
                at,
                width,
                height,
                color,
            },
            DisplayItem::Glyphs(glyphs),
            DisplayItem::Line(line),
        ] = items.as_slice()
        else {
            panic!("{items:?}");
        };
        assert_eq!(
            (*at, *width, *height),
            (
                Point {
                    x: Pt(50.0),
                    y: Pt(20.0)
                },
                Pt(20.5),
                Pt(11.5)
            )
        );
        assert_eq!(*color, Color::rgb(255, 255, 0));
        assert_eq!(
            glyphs.origin,
            Point {
                x: Pt(50.0),
                y: Pt(29.0)
            }
        );
        assert_eq!(glyphs.color, Color::BLACK);
        let places: Vec<(u16, f64)> = glyphs
            .clusters
            .iter()
            .flat_map(|cluster| &cluster.glyphs)
            .map(|glyph| (glyph.glyph.to_u16(), glyph.x.0))
            .collect();
        assert_eq!(places, [(2, 0.0), (2, 6.0), (1, 12.0), (2, 14.5)]);
        let texts: Vec<&str> = glyphs
            .clusters
            .iter()
            .map(|cluster| cluster.text.as_str())
            .collect();
        assert_eq!(texts, ["A", "A", " ", "A"]);
        // The underline: the test font's top at -100 units, 50 thick, 1 and 0.5 pt at
        // 10 pt, rounded to 1/600 in, 0.96 and 0.48 pt: its middle 1.20 pt below the
        // baseline.
        assert_eq!((line.from.x, line.to.x), (Pt(50.0), Pt(70.5)));
        assert!(
            (line.from.y.0 - 30.2).abs() < 1e-9 && (line.width.0 - 0.48).abs() < 1e-9,
            "{line:?}"
        );
    }

    /// The test font with Calibri's units per em and `post` underline, -232 and 134 units
    /// of 2048.
    fn calibri_underline() -> FontFace {
        let font = patched(minimal(), b"head", 18, &2048_u16.to_be_bytes());
        let post = [(-232_i16).to_be_bytes(), 134_i16.to_be_bytes()].concat();
        crate::testing::face(patched(font, b"post", 8, &post))
    }

    /// The lines of an underline of `kind` under a run from 10 to 50 pt on a baseline
    /// 100 pt down, at `size`, in `face`.
    fn underline_items(face: &FontFace, kind: UnderlineKind, size: f64) -> Vec<LineItem> {
        let style = RunStyle::default().with_underline(Some(Underline::default().with_kind(kind)));
        let mut out = Vec::new();
        decorations(
            face,
            ((Pt(size), 100.0), (Pt(size), 100.0)),
            &style,
            (&[(10.0, 50.0)], (10.0, 50.0)),
            Color::BLACK,
            &mut out,
        );
        line_items(&out).into_iter().copied().collect()
    }

    #[test]
    fn a_single_underline_is_where_word_puts_it_on_its_grid() {
        // Issue #309: Word places and sizes a single underline by the face's `post` table
        // at the run's size, the distance of its top below the baseline and its
        // thickness each rounded to 1/600 in (0.12 pt). Calibri's -232 and 134 units of
        // 2048 give a top 1.2461 pt below the baseline and 0.7197 pt thick at 11 pt,
        // drawn 1.20 and 0.72 (1.20 to 1.92 pt below); 2.7188 and 1.5703 pt at 24 pt,
        // drawn 2.76 and 1.56, as `E-underline.docx` and `E-underline-24.docx` show.
        let face = calibri_underline();
        for (size, top, thickness) in [(11.0, 1.2, 0.72), (24.0, 2.76, 1.56)] {
            let (middle, drawn) = underline_on_grid(&face, size / 2048.0);
            assert!((drawn - thickness).abs() < 1e-9, "{size}: {drawn}");
            assert!(
                (middle + top + thickness / 2.0).abs() < 1e-9,
                "{size}: {middle}"
            );
            // The same for words only and the thin dotted and dashed kinds, each with
            // its pattern from the run's left edge.
            let kinds = [
                (UnderlineKind::Single, LineStyle::Solid),
                (UnderlineKind::Words, LineStyle::Solid),
                (
                    UnderlineKind::Dotted,
                    LineStyle::Dashes(UnderlineDashes::Dotted),
                ),
                (
                    UnderlineKind::Dash,
                    LineStyle::Dashes(UnderlineDashes::Dash),
                ),
                (
                    UnderlineKind::DashLong,
                    LineStyle::Dashes(UnderlineDashes::DashLong),
                ),
                (
                    UnderlineKind::DotDash,
                    LineStyle::Dashes(UnderlineDashes::DotDash),
                ),
                (
                    UnderlineKind::DotDotDash,
                    LineStyle::Dashes(UnderlineDashes::DotDotDash),
                ),
            ];
            for (kind, style) in kinds {
                let lines = underline_items(&face, kind, size);
                let [line] = lines.as_slice() else {
                    panic!("{kind:?}: {lines:?}");
                };
                assert_eq!(line.style, style, "{kind:?}");
                assert_eq!((line.from.x, line.to.x), (Pt(10.0), Pt(50.0)), "{kind:?}");
                let centre = 100.0 + top + thickness / 2.0;
                assert!(
                    (line.from.y.0 - centre).abs() < 1e-9 && line.from.y == line.to.y,
                    "{kind:?} at {size}: {line:?}"
                );
                assert!(
                    (line.width.0 - thickness).abs() < 1e-9,
                    "{kind:?}: {line:?}"
                );
            }
        }
        // A thickness that rounds to nothing is one step of the grid.
        let (_, hairline) = underline_on_grid(&face, 0.5 / 2048.0);
        assert!((hairline - 0.12).abs() < 1e-9, "{hairline}");
    }

    #[test]
    fn heavy_dotted_and_dashed_underlines_keep_their_place_with_the_thin_ones_dashes() {
        // Issue #309: the dashes of the heavy kinds are as long as the thin ones'; their
        // place and thickness stay the face's, twice as thick, a hypothesis until a Word
        // render: the middle 1.6060 pt below the baseline at 11 pt, 1.4395 pt thick.
        let face = calibri_underline();
        let kinds = [
            (UnderlineKind::DottedHeavy, UnderlineDashes::Dotted),
            (UnderlineKind::DashedHeavy, UnderlineDashes::Dash),
            (UnderlineKind::DashLongHeavy, UnderlineDashes::DashLong),
            (UnderlineKind::DashDotHeavy, UnderlineDashes::DotDash),
            (UnderlineKind::DashDotDotHeavy, UnderlineDashes::DotDotDash),
        ];
        for (kind, pattern) in kinds {
            let lines = underline_items(&face, kind, 11.0);
            let [line] = lines.as_slice() else {
                panic!("{kind:?}: {lines:?}");
            };
            assert_eq!(line.style, LineStyle::Dashes(pattern), "{kind:?}");
            let middle = 100.0 + (232.0 + 67.0) / 2048.0 * 11.0;
            assert!((line.from.y.0 - middle).abs() < 1e-9, "{kind:?}: {line:?}");
            assert!(
                (line.width.0 - 2.0 * 134.0 / 2048.0 * 11.0).abs() < 1e-9,
                "{kind:?}: {line:?}"
            );
        }
    }

    #[test]
    fn a_wavy_underline_is_word_s_wave_in_proportion_to_its_size() {
        // Issue #309: Word's wave is drawn with a pen of 0.24 pt whatever the size (0.96 pt
        // heavy), its middle and swing in proportion to the size: 0.60 to 1.32 pt below
        // the baseline at 11 pt, so its middle 0.96 pt down and its swing 0.36 pt.
        let face = calibri_underline();
        for (size, middle, swing) in [
            (11.0, 0.96, 0.36),
            (24.0, 0.96 / 11.0 * 24.0, 0.36 / 11.0 * 24.0),
        ] {
            for (kind, pen) in [
                (UnderlineKind::Wave, 0.24),
                (UnderlineKind::WavyHeavy, 0.96),
            ] {
                let lines = underline_items(&face, kind, size);
                let [line] = lines.as_slice() else {
                    panic!("{kind:?}: {lines:?}");
                };
                let LineStyle::Wavy(drawn) = line.style else {
                    panic!("{kind:?}: {line:?}");
                };
                assert!(
                    (drawn.0 - swing).abs() < 1e-9,
                    "{kind:?} at {size}: {line:?}"
                );
                assert!(
                    (line.from.y.0 - (100.0 + middle)).abs() < 1e-9,
                    "{kind:?} at {size}: {line:?}"
                );
                assert_eq!(line.width, Pt(pen), "{kind:?}");
                assert_eq!((line.from.x, line.to.x), (Pt(10.0), Pt(50.0)));
            }
        }
    }

    #[test]
    fn superscripts_rise_leaders_fill_tabs_and_pictures_sit_on_the_baseline() {
        let plain = RunStyle::default();
        let superscript = RunStyle::default().with_vertical(VerticalPosition::Superscript);
        let (items, _) = painted(&[plain, superscript], |ids, document| {
            let (style, raised) = (
                ids.first().copied().expect("a style"),
                ids.get(1).copied().expect("a style"),
            );
            let image = document.add_image(ImageData::new(ImageFormat::Png, Vec::new()));
            let picture = crate::ir::Picture::new(image)
                .with_rotation(90.0)
                .with_flip_horizontal(true);
            let object =
                InlineObject::new(ObjectContent::Picture(picture), Size::new(Pt(8.0), Pt(5.0)));
            let props = ParagraphProps::default().with_tabs([TabStop::default()
                .with_position(Pt(40.0))
                .with_kind(TabKind::Start)
                .with_leader(TabLeader::Dot)]);
            let inlines = vec![
                Inline::text("A", style),
                Inline::text("A", raised),
                Inline::tab(style),
                Inline::Object(object),
            ];
            (props, inlines)
        });
        let glyph_runs: Vec<&GlyphItem> = items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(glyphs) => Some(glyphs),
                _ => None,
            })
            .collect();
        // The superscript is 3.5 pt higher, at 6 pt: the test font's ascent at 10 pt less
        // its ascent at 6 pt, as Word measures them (75 dots, 9 pt, and 45 dots, 5.5 pt),
        // and as high as the offset the font recommends, 350 units of 1000.
        let (Some(first), Some(raised)) = (glyph_runs.first(), glyph_runs.get(1)) else {
            panic!("{items:?}");
        };
        assert!((first.origin.y.0 - raised.origin.y.0 - 3.5).abs() < 1e-9);
        assert_eq!(raised.size, Pt(6.0));
        // The test font has no period: no leader is drawn.
        assert_eq!(glyph_runs.len(), 2);
        // The picture: its bottom on the baseline, at the tab's stop.
        let picture = items.iter().find_map(|item| match item {
            DisplayItem::Image(image) => Some(*image),
            _ => None,
        });
        let picture = picture.expect("a picture");
        assert_eq!(
            picture.at,
            Point {
                x: Pt(90.0),
                y: Pt(first.origin.y.0 - 5.0)
            }
        );
        assert_eq!((picture.width, picture.height), (Pt(8.0), Pt(5.0)));
        // Turned and mirrored as the picture is, for the painter.
        assert_eq!(picture.rotation, 90.0);
        assert!(picture.flip_horizontal && !picture.flip_vertical);
    }

    #[test]
    fn colours_mix_and_automatic_text_turns_white_on_dark() {
        assert_eq!(
            mix(Color::BLACK, Color::WHITE, 0.2),
            Color::rgb(204, 204, 204)
        );
        assert_eq!(text_color(ColorValue::Auto, None), Color::BLACK);
        assert_eq!(
            text_color(ColorValue::Auto, Some(Color::rgb(0, 0, 80))),
            Color::WHITE
        );
        assert_eq!(
            text_color(ColorValue::Auto, Some(Color::rgb(200, 200, 200))),
            Color::BLACK
        );
        let red = Color::rgb(255, 0, 0);
        assert_eq!(text_color(ColorValue::Rgb(red), Some(Color::BLACK)), red);
        assert!(
            matches!(pattern_share(ShadingPattern::Percent12), Share::Exact(share) if (share - 0.125).abs() < 1e-12)
        );
        assert!(matches!(
            pattern_share(ShadingPattern::DiagonalStripe),
            Share::Approximate(_)
        ));
        assert_eq!((luma(Color::WHITE), luma(Color::BLACK)), (255_000, 0));
    }

    #[test]
    fn automatic_text_turns_white_where_word_s_reference_turns_it() {
        // E-auto-color.docx, and 404040 from E-bar-tab.docx: the fills on which Word
        // draws automatic text white.
        let white = [0x333333, 0x191919, 0x0000FF, 0x002060];
        let black = [
            0xE6E6E6, 0xCCCCCC, 0xB2B2B2, 0x999999, 0x808080, 0x666666, 0x4D4D4D, 0x404040,
            0xFF0000, 0x00B050, 0xFFFF00,
        ];
        let rgb = |hex: u32| Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
        for (fills, expected) in [(&white[..], Color::WHITE), (&black[..], Color::BLACK)] {
            for &fill in fills {
                assert_eq!(
                    text_color(ColorValue::Auto, Some(rgb(fill))),
                    expected,
                    "{fill:06X}"
                );
            }
        }
    }
}
