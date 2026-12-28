//! What a page draws past its edges, where no page shows it: the layout leaves text and
//! pictures where the document puts them, as Word does with text lowered past the foot of a
//! page (`E-lowered-foot.docx`, `E-lowered-foot-measure.docx`), and names in the report each
//! edge something is drawn past, once.
//!
//! Lines are measured where their paragraph is put on the page, in the body, headers,
//! footers, notes and text boxes ([`past_lines`]). What table cells hold is laid out from the
//! top left corner of its row, before the page is known, so it is measured as the table is
//! moved onto its page ([`put_on_page`]).

use std::ops::Range;

use crate::display::{
    DisplayItem, GlyphItem, LeaderItem, Point, drawn_rotation, rise_at, room_past_frame,
};
use crate::fonts::Fonts;
use crate::ir::{AnchoredObject, Document, Inline, ObjectContent, Paragraph, ShapeGeometry};
use crate::itemize::{Item, StyleFont};
use crate::lines::{Piece, PieceKind, inline_at};
use crate::metrics::{TypoRule, line_metrics};
use crate::paragraph::ParagraphLayout;
use crate::report::{Location, ReportKind};
use crate::tables::move_item;

/// How far past an edge something is drawn before it counts: a twip, the unit of page
/// sizes, so that a picture as wide as its page, whose size is in EMU, is not past it.
const EPSILON: f64 = 0.05;

/// The part of its font's ascent that a line's letters take: a font's ascent keeps room for
/// accents above its capitals, which are about 0.7 to 0.8 of it high (Noto Sans, Carlito,
/// Liberation Sans). Text whose empty room alone is past the top edge is shown whole, as in
/// the header of `E-header-cut-distance.docx`.
const LETTERS: f64 = 0.75;

/// The left, top, right and bottom edges of something on a page, from the page's top left
/// corner.
type Bounds = [f64; 4];

/// The edges of its page that text or a picture is drawn past: left, top, right, bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PastEdges([bool; 4]);

impl PastEdges {
    /// Adds the edges of a page `width` by `height` that `bounds` reach past.
    fn add(&mut self, [left, top, right, bottom]: Bounds, (width, height): (f64, f64)) {
        let reaches = [
            left < -EPSILON,
            top < -EPSILON,
            right > width + EPSILON,
            bottom > height + EPSILON,
        ];
        for (past, reaches) in self.0.iter_mut().zip(reaches) {
            *past |= reaches;
        }
    }

    /// Whether anything is drawn past an edge.
    pub(crate) fn any(self) -> bool {
        self.0.contains(&true)
    }

    /// Reports each of the edges, once.
    pub(crate) fn report(self, fonts: &mut Fonts<'_>, location: &Location) {
        for (past, edge) in self.0.into_iter().zip(["left", "top", "right", "bottom"]) {
            if past {
                fonts.report_once(
                    ReportKind::Overflow,
                    location,
                    format!(
                        "a line's text or picture is drawn past the {edge} edge of its page, \
                         where no page shows it"
                    ),
                );
            }
        }
    }
}

/// The edges of a page of size `page` that the text and inline objects of `lines` of
/// `paragraph`, laid out as `layout`, the first with its top left corner at `origin`, are
/// drawn past.
///
/// From its baseline the text of a line reaches up as far as its letters ([`LETTERS`]), and
/// down as far as the depth of its glyphs (`Line::glyph_descent`), so it counts even where its
/// box ends within the body, as one of exact spacing whose text is lowered does (#677). Across
/// it reaches from its first piece to its last. A check box is part of the text and reaches up
/// as far as its lines. An inline object is measured by itself, where it is drawn
/// ([`object_bounds`]). What draws nothing is not
/// measured: the line of an empty paragraph, whose depth is its mark's, one that only anchors
/// a floating object, which has a place of its own, and the spaces that hang at a line's end.
pub(crate) fn past_lines(
    (document, paragraph): (&Document, &Paragraph),
    (layout, lines): (&ParagraphLayout, Range<usize>),
    origin: Point,
    page: (f64, f64),
    fonts: &mut Fonts<'_>,
) -> PastEdges {
    let mut past = PastEdges::default();
    let mut top = origin.y.0;
    for line in layout.lines.get(lines).unwrap_or(&[]) {
        let baseline = top + line.above.0 + line.baseline.0;
        top += line.advance();
        // How far left, up from the baseline and right the text of the line reaches.
        let mut reach: Option<(f64, f64, f64)> = None;
        // The line's ascent keeps it on the page as a rule, and the fonts need not be asked.
        let below_edge = baseline - line.ascent.0 >= 0.0;
        // An object that its effects' room leaves no width hangs at the end of its line, and is
        // drawn all the same.
        let shown =
            |piece: &&Piece| !piece.hanging || matches!(piece.kind, PieceKind::Object { .. });
        for piece in line.pieces.iter().filter(shown) {
            let up = match piece.kind {
                PieceKind::Text { .. } | PieceKind::Hyphen { .. } if below_edge => line.ascent.0,
                PieceKind::Text { item, .. } | PieceKind::Hyphen { item, .. } => {
                    letters_top(document, layout, item, fonts).unwrap_or(line.ascent.0)
                }
                PieceKind::CheckBox { item } => {
                    check_box_top(document, layout, item, fonts).unwrap_or(line.ascent.0)
                }
                PieceKind::Object {
                    item,
                    height: Some(height),
                } => {
                    let at = (origin.x.0 + piece.x.0, baseline - height.0);
                    if let Some(bounds) = object_bounds((document, paragraph), layout, item, at) {
                        past.add(bounds, page);
                    }
                    continue;
                }
                _ => continue,
            };
            let (start, end) = (piece.x.0, piece.x.0 + piece.width.0);
            reach = Some(reach.map_or((start, up, end), |(left, highest, right)| {
                (left.min(start), highest.max(up), right.max(end))
            }));
        }
        if let Some((left, up, right)) = reach {
            let bounds = [
                origin.x.0 + left,
                baseline - up,
                origin.x.0 + right,
                baseline + line.glyph_descent.0,
            ];
            past.add(bounds, page);
        }
    }
    past
}

/// Where the inline object of item `item` of `paragraph` of `document`, laid out as `layout`,
/// is drawn, the top left corner of its place in the line at `at`: its frame, inside the room it
/// takes ([`room_past_frame`]), a turned picture as it is turned, with what the line along it
/// draws outside it.
fn object_bounds(
    (document, paragraph): (&Document, &Paragraph),
    layout: &ParagraphLayout,
    item: usize,
    at: (f64, f64),
) -> Option<Bounds> {
    let Some(Item::Object(path)) = layout.itemized.items.get(item) else {
        return None;
    };
    let Some(Inline::Object(object)) = inline_at(paragraph.inlines(), path) else {
        return None;
    };
    let size = layout.frame_size(item, object.size());
    let extent = room_past_frame(document, (object.content(), size), object.effect_extent());
    let size = (size.width().0, size.height().0);
    let at = (at.0 + extent.left().0, at.1 + extent.top().0);
    let [left, top, right, bottom] = turned(at, size, rotation(document, object.content()));
    let (across, down) = line_reach(object.content(), size);
    Some([left - across, top - down, right + across, bottom + down])
}

/// How far across and down the page the line that `content` draws along its frame of size
/// `size`, or from corner to corner of it, reaches past that frame: the line is centred
/// there, half of its width at each side (`display`).
fn line_reach(content: &ObjectContent, (width, height): (f64, f64)) -> (f64, f64) {
    let (half, slanted) = match content {
        ObjectContent::Picture(_) => return (0.0, 0.0),
        ObjectContent::TextBox(text_box) => {
            let outline = text_box.outline();
            (outline.map_or(0.0, |it| it.width().0 / 2.0), false)
        }
        ObjectContent::Shape(shape) => (
            shape.line().map_or(0.0, |it| it.width().0 / 2.0),
            shape.geometry() != ShapeGeometry::Rectangle,
        ),
    };
    if !slanted {
        return (half, half);
    }
    // Its ends are square to its own direction. One without a length draws nothing.
    let length = width.hypot(height);
    if length > 0.0 {
        (half * height / length, half * width / length)
    } else {
        (0.0, 0.0)
    }
}

/// How many degrees what `content`, of an object of `document`, shows is drawn turned clockwise
/// about the middle of its frame ([`drawn_rotation`]).
pub(crate) fn rotation(document: &Document, content: &ObjectContent) -> f64 {
    match content {
        ObjectContent::Picture(picture) => {
            drawn_rotation(document, picture.image(), picture.rotation())
        }
        _ => 0.0,
    }
}

/// How far above the line's baseline the letters of text item `item` of `layout` reach:
/// [`LETTERS`] of its face's ascent at the size it is drawn at, and its rise.
fn letters_top(
    document: &Document,
    layout: &ParagraphLayout,
    item: usize,
    fonts: &mut Fonts<'_>,
) -> Option<f64> {
    let Some(Item::Text(run)) = layout.itemized.items.get(item) else {
        return None;
    };
    let face = fonts.face(run.face?)?;
    let ascent = line_metrics(face.face(), run.size, TypoRule::default()).ascent;
    let style = document.run_style(run.style)?;
    Some(ascent.0 * LETTERS + rise_at(style, run.formatted_size, Some(&face)))
}

/// How far above the line's baseline the lines of the check box of item `item` of `layout`
/// reach.
fn check_box_top(
    document: &Document,
    layout: &ParagraphLayout,
    item: usize,
    fonts: &mut Fonts<'_>,
) -> Option<f64> {
    let Some(&Item::CheckBox(check_box, id)) = layout.itemized.items.get(item) else {
        return None;
    };
    let style = document.run_style(id)?;
    let (_, face) = StyleFont::of(style).face(fonts);
    Some(check_box.top() + rise_at(style, check_box.formatted, face.as_deref()))
}

/// Moves `items`, what a table of `document` draws, by `by` onto a page of size `page`, and
/// returns the edges of it that their text, the lines under and through it, its tab leaders and
/// pictures are drawn past: as far as the clips of rows of exact height leave them, since what
/// those cut off is not drawn at all.
pub(crate) fn put_on_page(
    document: &Document,
    items: &mut [DisplayItem],
    by: Point,
    page: (f64, f64),
    fonts: &mut Fonts<'_>,
) -> PastEdges {
    let mut past = PastEdges::default();
    // The clips in effect, the innermost last: each what it and those around it leave.
    let mut clips: Vec<Bounds> = Vec::new();
    for item in items {
        move_item(item, by.x.0, by.y.0);
        let bounds = match item {
            DisplayItem::PushClip { at, width, height } => {
                let clip = [at.x.0, at.y.0, at.x.0 + width.0, at.y.0 + height.0];
                clips.push(clips.last().map_or(clip, |outer| common(clip, *outer)));
                None
            }
            DisplayItem::PopClip => {
                clips.pop();
                None
            }
            DisplayItem::Glyphs(run) => run_bounds(run, page, fonts),
            DisplayItem::Leader(leader) => leader_bounds(leader, page, fonts),
            // The line under spaces shows, as the blank of a form does.
            DisplayItem::Line(line) if line.of_text => {
                let half = (line.width.0 / 2.0).max(EPSILON);
                Some([
                    line.from.x.0.min(line.to.x.0),
                    line.from.y.0.min(line.to.y.0) - half,
                    line.from.x.0.max(line.to.x.0),
                    line.from.y.0.max(line.to.y.0) + half,
                ])
            }
            DisplayItem::Image(image) => Some(turned(
                (image.at.x.0, image.at.y.0),
                (image.width.0, image.height.0),
                drawn_rotation(document, image.image, image.rotation),
            )),
            _ => None,
        };
        let shown = bounds.map(|bounds| clips.last().map_or(bounds, |clip| common(bounds, *clip)));
        if let Some(shown) = shown
            .filter(|[left, top, right, bottom]| right - left > EPSILON && bottom - top > EPSILON)
        {
            past.add(shown, page);
        }
    }
    past
}

/// The least box around a frame of size `size` with its top left corner at `at`, turned by
/// `rotation` degrees about its middle.
fn turned(at: (f64, f64), (width, height): (f64, f64), rotation: f64) -> Bounds {
    let (sin, cos) = rotation.to_radians().sin_cos();
    let across = (width * cos.abs() + height * sin.abs()) / 2.0;
    let down = (width * sin.abs() + height * cos.abs()) / 2.0;
    let (x, y) = (at.0 + width / 2.0, at.1 + height / 2.0);
    [x - across, y - down, x + across, y + down]
}

/// Whether `object` of `document`, its frame's top left corner at `at`, is wholly outside a page
/// of size `page`, a turned picture as it is drawn turned.
pub(crate) fn off_page(
    document: &Document,
    object: &AnchoredObject,
    at: (f64, f64),
    page: (f64, f64),
) -> bool {
    let size = (object.size().width().0, object.size().height().0);
    let [left, top, right, bottom] = turned(at, size, rotation(document, object.content()));
    right <= EPSILON || bottom <= EPSILON || left >= page.0 - EPSILON || top >= page.1 - EPSILON
}

/// What `first` and `second` have in common; its edges cross where that is nothing.
fn common(first: Bounds, second: Bounds) -> Bounds {
    let ([left, top, right, bottom], [x, y, end, foot]) = (first, second);
    [left.max(x), top.max(y), right.min(end), bottom.min(foot)]
}

/// Where the glyphs of `run` that are no spaces are, from the height of their letters
/// ([`LETTERS`]) to the descent of their face; `None` for a run of spaces, as those at the
/// end of a line are, those of a symbol font (U+F020) too, and for one far enough from the
/// edges of a page of size `page`, whose face then need not be looked up.
fn run_bounds(run: &GlyphItem, page: (f64, f64), fonts: &mut Fonts<'_>) -> Option<Bounds> {
    let (x, y) = (run.origin.x.0, run.origin.y.0);
    let last = run.clusters.iter().rev().find_map(|it| it.glyphs.last())?;
    if far_inside(run, x + last.x.0, page) {
        return None;
    }
    let space = |ch: char| ch.is_whitespace() || ch == '\u{F020}';
    let face = fonts.face(run.face)?;
    let face = face.face();
    let units = f64::from(face.units_per_em().max(1));
    let shown = run
        .clusters
        .iter()
        .filter(|cluster| cluster.text.is_empty() || !cluster.text.chars().all(space))
        .flat_map(|cluster| &cluster.glyphs)
        .map(|glyph| {
            let advance = f64::from(face.advance_width(glyph.glyph).unwrap_or(0));
            let from = x + glyph.x.0;
            (from, from + advance * run.size.0 / units * run.h_scale)
        });
    let (left, right) =
        shown.reduce(|(left, right), (from, to)| (left.min(from), right.max(to)))?;
    let metrics = line_metrics(face, run.size, TypoRule::default());
    Some([
        left,
        y - metrics.ascent.0 * LETTERS,
        right,
        y + metrics.descent.0,
    ])
}

/// Where the glyphs of `leader` are, as [`run_bounds`] has them. A leader draws whole glyphs
/// only, so it may end before its tab does.
fn leader_bounds(leader: &LeaderItem, page: (f64, f64), fonts: &mut Fonts<'_>) -> Option<Bounds> {
    if far_inside(&leader.run, leader.run.origin.x.0 + leader.width.0, page) {
        return None;
    }
    run_bounds(&leader.glyphs()?, page, fonts)
}

/// Whether `run`, whose last glyph is at `end`, is too far from the edges of a page of size
/// `page` to reach past one: no glyph is drawn farther than four times its size from its
/// place, as the PDF's painter has it (`render.rs`).
fn far_inside(run: &GlyphItem, end: f64, (width, height): (f64, f64)) -> bool {
    let (x, y) = (run.origin.x.0, run.origin.y.0);
    let down = 4.0 * run.size.0;
    let across = down * run.h_scale.max(1.0);
    x >= across && end + across <= width && y >= down && y + down <= height
}
