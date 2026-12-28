//! Text wrapped around floating objects (#511): the band of the page each floating object
//! of the body keeps text out of, and the room that leaves a line. A floating table keeps
//! text out as an object wrapped square on both sides ([`Exclusion::around_table`]).
//!
//! Word's renders of `E-wrap-square.docx`, `E-wrap-top-bottom.docx`, `E-wrap-textbox.docx`
//! and `E-wrap-vml.docx` show the rules here. A line meets an object when its box, from its
//! top to its bottom, overlaps the object's band: from the top of the object's frame less
//! the effects it draws above it (`wp:effectExtent`) and its distance above (`distT`) to
//! the bottom of the frame, the effects below it and its distance below (`distB`); the frame of
//! a picture drawn turned by about a quarter is its turned one, in Word 2010's mode and later
//! ([`room_past_frame`]). On page 8 of `business/letter-dol-cobra-election-notice`, the form's
//! first line goes 1.5 pt below the frame of the instruction box above it, as far as the box's
//! effects reach, with no distance. The ninth line of case 01 of `E-wrap-square`, whose top is
//! 0.56 pt above the bottom of the picture, goes beside it, the tenth starts at the margin; in
//! case 09, 36 pt below the paragraph's top, the third line, whose bottom reaches 4.3 pt into
//! the band, goes beside it. A line beside an object wrapped square starts its distance at the
//! right (`distR`) past the frame, or ends its distance at the left (`distL`) before it: at
//! 189 pt for a picture of 108 pt at the margin of 72 pt and 9 pt (case 01), 180 with no
//! distances (case 07), 198 with 18 pt (case 08); case 02, at the right margin, ends the
//! lines 9 pt before the picture. Text goes on the side the object's [`WrapSide`] allows:
//! the left only (case 05), the right only (case 06), the side with more room (case 04). A
//! line that meets an object wrapped top and bottom goes below the band, its top at the
//! band's bottom (`E-wrap-top-bottom` cases 01, 02 with 12 pt below, 04 at 40 pt below the
//! paragraph's top, where the first two lines stay above it, and 06 from the page's top),
//! even where the object leaves room beside it (case 03, a picture of 72 pt centred).
//!
//! Where an object lets text go on both sides and both leave it room, a line takes both, at
//! the same height: its text fills the part left of the object, goes on in the part right
//! of it, and from there on to the next line's left part. On page 2 of `E-wrap-square`,
//! case 03 centres a picture of 108 pt in the column from 72 to 523.3 pt, its frame from
//! 243.65 to 351.65: the first line is "Text 01 of case 03 wraps around the", from 72 to
//! 234.2, ending before 234.65, `distL` (9 pt) before the frame, and "object. Text 02 of
//! case 03 wraps", from 360.7, `distR` past it, the tops of the words of both at 87.6 and
//! their text at the start, as the paragraph aligns it; the next line starts with "around
//! the object." on the left. `E-wrap-tight` case 07 (tight around a U open at the top,
//! whose outline is as wide as the frame), `E-wrap-vml` case 02 and `E-wrap-textbox` case
//! 02 (a box of 180 pt, the parts from 72 and from 396.7) do the same, and so do cases 03
//! and 05 of `E-vml-pictures`, pictures of 72 pt whatever side has more room: 144 pt from
//! the margin, more on the right (the right part from 297.1), and 300 pt from the page's
//! edge, more on the left (the right part from 381.1).
//!
//! Hypotheses until Word renders rule documents for them: the parts of a line are one line,
//! with one top, baseline and height, those of all their text (Word's references have text
//! of one size only), and widow and orphan control count it as one; each part is aligned
//! and justified as a line of its own, the paragraph's last part not justified, the first
//! line's indent and list label going in the first part that holds its text, and tab stops
//! measured from the column's start edge as on any line, a tab to a stop past the end of
//! a part that ends at an object reaching that end in every mode (`lines::PastEnd`); a part
//! is filled by first fit as a
//! line is, but one that a later part of the line follows ends only where a line may end:
//! where the word or the inline object that would start it does not fit in it, it stays
//! empty, without what takes no room before that (an anchor, a note's mark), and the line
//! goes on in the next part, so that a word is not cut across the parts and an inline
//! object is not drawn over the object beside a part narrower than it (`E-wrap-parts` case
//! 01: a side of 20 pt is empty beside each word wider than it; that an inline object which
//! would start a part leaves it empty too is a hypothesis), the last part as well, and a
//! line none of whose parts takes anything goes below the band that ends first (the Word
//! sweep of floating objects, rules b.4 and b.5; for an inline object that would start a
//! part a hypothesis, #662); a break of any
//! kind or the paragraph's end ends the line in the part it is in, and the parts after it
//! stay empty; where several objects meet a line, it takes every part they leave it, from
//! left to right; a side narrower than [`LEAST_ROOM`], measured to the column's edge, takes
//! no text, and a line with no wider
//! room goes below the band that ends first, as below an object wrapped top and bottom; the
//! paragraph's indents still hold beside an object, the object's edge narrowing a line only
//! where it is past the indent; and the effects an object draws beyond its frame at the
//! left and right keep text out as far as they reach, as those above and below do.
//!
//! Text wrapped tight or through goes around the object's wrap polygon ([`Outline`]), the
//! points Office reads in a space of 21600 by 21600 over the frame: a line keeps out of it,
//! over the line's height, from its leftmost point to its rightmost (tight) or out of each
//! of its parts apart (through, so that text goes into its openings), with the distances at
//! the left and right; the distances above and below keep the line from the polygon's top
//! and bottom. In `E-wrap-tight`, the lines beside a triangle pointing right (case 03) start
//! where the triangle reaches furthest within them, its distance past it, within 0.3 pt of
//! Word's; the middle half of a picture (case 05) keeps out only the lines that reach it;
//! 18 pt above and below the whole picture (case 06) keep the line above it and the line
//! below it beside it; and through a U open at the top (case 08), each line beside its arms
//! has a part in the opening, its distance from each arm, but the line that reaches its
//! bottom bar. In Word 2010's mode and later a picture's polygon turns as the picture is drawn
//! turned ([`rotation`]), about the middle of its frame, by any angle, and is not mirrored with
//! it: LibreOffice's `position-and-rotation.docx` and `tdf95970.docx`, written by Word 2010 and
//! 2013, hold pictures turned by 110 degrees and, mirrored, by 12.9, and the steps of the
//! polygons Word drew around them are level and upright only so. No Word render has such a
//! picture, but the text of the first says which of its words are left of it, and they are.
//! Hypotheses: a polygon turns with its picture in Word 2007's mode and older ones too, where
//! the picture's frame is taken not to turn; text goes into an opening only where the object
//! lets it go on both sides; effects do not widen a polygon; and a line with no room beside a
//! polygon goes below the polygon's band, as beside a frame.

use officewright_core::Pt;

use std::sync::Arc;

use crate::display::room_past_frame;
use crate::edges::rotation;
use crate::ir::{AnchoredObject, Document, Insets, Size, TablePosition, Wrap, WrapSide};

/// Lengths closer than this are equal: a line that reaches a band only by rounding does
/// not meet it.
const EPSILON: f64 = 1e-6;

/// What the lines of a paragraph go around: the floating objects of its page.
pub(crate) struct Around<'a> {
    /// The first lines as laid out before, which stay as they are.
    pub(crate) kept: Vec<Kept>,
    /// What the floating objects keep text out of.
    pub(crate) exclusions: &'a [Exclusion],
    /// Where the column's start edge is across the page, and the top of the first line
    /// after those kept down it.
    pub(crate) origin: (f64, f64),
    /// The height of that line as laid out before, which fitting it starts from.
    pub(crate) estimate: f64,
}

/// A line as laid out before, which stays as it is (`Around::kept`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Kept {
    /// The room above it (`Line::above`).
    pub(crate) above: Pt,
    /// The parts of the column it had (`Line::parts`).
    pub(crate) rooms: Vec<(Pt, Pt)>,
    /// The objects it met past its end (`Line::objects`).
    pub(crate) objects: Vec<(Pt, Pt)>,
    /// The width of the column it was laid out for (`Line::column`).
    pub(crate) column: Pt,
}

/// The narrowest room beside a floating object that takes text. Word fills a side of 20 pt
/// with a word of 19.8 pt (`E-wrap-parts` case 01); a narrower one no render shows: the 18 pt
/// left of the outline of `E-wrap-tight` case 05 stay empty beside words that are all wider.
pub(crate) const LEAST_ROOM: f64 = 18.0;

/// The most floating objects of a page that text goes around; it runs over or under the
/// others, which is reported. Beside the objects a line meets, [`room`] keeps at most one
/// part of the line more than there are objects, and takes time in the cube of them at
/// worst, so that this bounds it; a page of a document seldom has more than a few.
pub(crate) const MAX_EXCLUSIONS: usize = 32;

/// What a floating object keeps text out of, in points from the page's top left corner: the
/// band down the page from the top of its frame less its effects and its distance above to
/// the bottom of its frame, its effects and its distance below, and across it the frame with
/// its effects and its distances at the left and right. Its sides never cross: `top` is at
/// most `bottom`, and `left` at most `right` (`Exclusion::within`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Exclusion {
    pub(crate) top: f64,
    pub(crate) bottom: f64,
    pub(crate) left: f64,
    pub(crate) right: f64,
    /// The sides text may go on; `None` for neither, as text wrapped top and bottom.
    pub(crate) side: Option<WrapSide>,
    /// The outline text wrapped tight or through goes around, where the object has one;
    /// the band's sides are then those of the outline with the distances.
    pub(crate) outline: Option<Arc<Outline>>,
}

/// The most points of an outline that text goes around: a line beside an object takes
/// time in proportion to them, so that an outline of more is left out, the object's frame
/// taking its place, which is reported.
pub(crate) const MAX_OUTLINE_POINTS: usize = 1024;

/// The most outline points the objects of a page go around in all. Each line beside them
/// takes time in proportion to the points of the outlines it meets, so that a page of
/// many lines beside many outlines would take time out of proportion to the document:
/// past this bound, an object goes around its frame in place of its outline, in the order
/// the page lays its objects out, which is reported.
pub(crate) const MAX_PAGE_OUTLINE_POINTS: usize = MAX_OUTLINE_POINTS;

/// The outline of a floating object that text wrapped tight or through goes around, in
/// points from the page's top left corner, and the distances the object keeps from text.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Outline {
    /// The corners in order, the last joined to the first.
    pub(crate) points: Vec<(f64, f64)>,
    /// Whether text may go into the outline's openings (wrapped through), or stays out of
    /// all of it from its leftmost to its rightmost point (wrapped tight).
    pub(crate) through: bool,
    /// The distances at the left, top, right and bottom (`distL` and the others).
    pub(crate) distances: (f64, f64, f64, f64),
}

impl Outline {
    /// The parts across the page that a line from `top` to `bottom` down it may not take,
    /// from left to right, apart: where the outline is within the distance above and below
    /// the line, with the distances at its left and right. Wrapped tight, one part, from the
    /// leftmost of them to the rightmost.
    fn kept_out(&self, top: f64, bottom: f64) -> Vec<(f64, f64)> {
        let (left, above, right, below) = self.distances;
        // The outline keeps its distance above (`distT`) from the text above it and its
        // distance below (`distB`) from the text below it.
        let (from, to) = (top - below, bottom + above);
        let mut spans = across(&self.points, from, to);
        if !self.through {
            spans = match (spans.first(), spans.last()) {
                (Some(first), Some(last)) => vec![(first.0, last.1)],
                _ => Vec::new(),
            };
        }
        let mut out: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
        for (start, end) in spans {
            let (start, end) = (start - left, end + right);
            match out.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => out.push((start, end)),
            }
        }
        out
    }
}

/// Where across the page the polygon of `points` is, from `top` to `bottom` down it: its
/// parts, from left to right, apart. A part of the polygon within the band reaches across
/// as far as its edges in the band, or the polygon's inside at the band's top or bottom,
/// so that the edges cut to the band and the inside along the band's two lines give every
/// part.
fn across(points: &[(f64, f64)], top: f64, bottom: f64) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let edges = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len());
    for (&(x0, y0), &(x1, y1)) in edges {
        if (y0 < top && y1 < top) || (y0 > bottom && y1 > bottom) {
            continue;
        }
        let at = |y: f64| {
            if (y1 - y0).abs() < EPSILON {
                x0
            } else {
                x0 + (x1 - x0) * (y - y0) / (y1 - y0)
            }
        };
        let (low, high) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        let (a, b) = (at(low.max(top)), at(high.min(bottom)));
        let (a, b) = if (y1 - y0).abs() < EPSILON {
            (x0, x1)
        } else {
            (a, b)
        };
        spans.push((a.min(b), a.max(b)));
    }
    for y in [top, bottom] {
        let mut crossings: Vec<f64> = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .take(points.len())
            .filter(|&(&(_, y0), &(_, y1))| (y0 <= y) != (y1 <= y))
            .map(|(&(x0, y0), &(x1, y1))| x0 + (x1 - x0) * (y - y0) / (y1 - y0))
            .collect();
        crossings.sort_by(f64::total_cmp);
        spans.extend(crossings.chunks_exact(2).filter_map(|pair| match pair {
            [start, end] => Some((*start, *end)),
            _ => None,
        }));
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 + EPSILON => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

impl Exclusion {
    /// What `object` keeps text out of in a document in Word 2013's mode, as
    /// [`Exclusion::within`] with any outline.
    #[cfg(test)]
    pub(crate) fn of(object: &AnchoredObject, at: (f64, f64)) -> Option<Self> {
        use crate::ir::{CompatMode, DocumentSettings};

        let settings = DocumentSettings::default().with_compat_mode(CompatMode::Word2013);
        let document = Document::new(settings);
        Self::within(&document, object, (object.size(), at), MAX_OUTLINE_POINTS)
    }

    /// How far what this object keeps text out of reaches past its frame of `size`, the top left
    /// corner at `at`, at each side: without end at the left and right where no text goes beside
    /// it, and `None` where text goes around its outline.
    pub(crate) fn past_frame(&self, (x, y): (f64, f64), size: Size) -> Option<Insets> {
        if self.outline.is_some() {
            return None;
        }
        let (left, right) = match self.side {
            Some(_) => (x - self.left, self.right - x - size.width().0),
            None => (f64::INFINITY, f64::INFINITY),
        };
        Some(
            Insets::default()
                .with_left(Pt(left))
                .with_top(Pt(y - self.top))
                .with_right(Pt(right))
                .with_bottom(Pt(self.bottom - y - size.height().0)),
        )
    }

    /// What `object` of `document`, the top left corner of its frame at `at`, keeps text out
    /// of: nothing when text does not wrap around it. Its outline is one of at most `points`
    /// points, those the page has left of [`MAX_PAGE_OUTLINE_POINTS`]: an object whose outline
    /// has more goes around its frame.
    ///
    /// Effects may be negative (`wp:effectExtent` is an ST_Coordinate), and those at two
    /// opposite sides can take more than the frame and the distances there give, so that
    /// the band would end before it starts. Across or down, such a band is empty, at the
    /// middle of the frame: a hypothesis, as no Word render has such an object. A line that
    /// reaches past that middle still goes beside it or below it, as beside a frame of no
    /// width, and the parts of a line beside the band never overlap (`Exclusion::beside`).
    pub(crate) fn within(
        document: &Document,
        object: &AnchoredObject,
        (size, (x, y)): (Size, (f64, f64)),
        points: usize,
    ) -> Option<Self> {
        let side = match object.wrap() {
            Wrap::None => return None,
            Wrap::TopAndBottom => None,
            Wrap::Square | Wrap::Tight | Wrap::Through => Some(object.wrap_side()),
        };
        let distances = object.distances();
        let effects = room_past_frame(document, (object.content(), size), object.effect_extent());
        let (width, height) = (size.width().0, size.height().0);
        if let Some(outline) = outline(document, object, (size, (x, y)))
            .filter(|outline| outline.points.len() <= points)
        {
            let (left, above, right, below) = outline.distances;
            let (mut top, mut bottom, mut start, mut end) = (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            );
            for &(px, py) in &outline.points {
                (top, bottom) = (top.min(py), bottom.max(py));
                (start, end) = (start.min(px), end.max(px));
            }
            return Some(Self {
                top: top - above,
                bottom: bottom + below,
                left: start - left,
                right: end + right,
                side,
                outline: Some(Arc::new(outline)),
            });
        }
        let (top, bottom) = band(
            y - effects.top().0 - distances.top().0,
            y + height + effects.bottom().0 + distances.bottom().0,
            y + height / 2.0,
        );
        let (left, right) = band(
            x - effects.left().0 - distances.left().0,
            x + width + effects.right().0 + distances.right().0,
            x + width / 2.0,
        );
        Some(Self {
            top,
            bottom,
            left,
            right,
            side,
            outline: None,
        })
    }

    /// What a floating table keeps text out of, across the page from `left` to `right` and
    /// down it from `top` to `bottom`, with the distances from the text that its `position`
    /// gives, at a side without one its [`text_gap`](TablePosition::text_gap): text goes on at
    /// both its sides, as beside an object wrapped square (Word's render of
    /// `E-table-float-center-margins`).
    pub(crate) fn around_table(
        (left, right): (f64, f64),
        (top, bottom): (f64, f64),
        position: &TablePosition,
    ) -> Self {
        let distances = position.distances();
        let beside = |distance: Pt| {
            if distance.0 > 0.0 {
                distance.0
            } else {
                position.text_gap().0
            }
        };
        let (top, bottom) = band(top - distances.top().0, bottom + distances.bottom().0, top);
        let (left, right) = (
            left - beside(distances.left()),
            right + beside(distances.right()),
        );
        let (left, right) = band(left, right, left);
        Self {
            top,
            bottom,
            left,
            right,
            side: Some(WrapSide::BothSides),
            outline: None,
        }
    }

    /// How many outline points the object goes around (`MAX_PAGE_OUTLINE_POINTS`).
    pub(crate) fn outline_points(&self) -> usize {
        self.outline
            .as_ref()
            .map_or(0, |outline| outline.points.len())
    }

    /// Whether a line from `top` to `bottom` down the page meets the band.
    pub(crate) fn meets(&self, top: f64, bottom: f64) -> bool {
        top < self.bottom - EPSILON && bottom > self.top + EPSILON
    }

    /// The parts across the page that the object keeps a line from `top` to `bottom` down
    /// the page out of, from left to right, apart: its band's sides, or where its outline
    /// is (`Outline::kept_out`). It is worked out once for each line and object, as it
    /// takes time in proportion to the outline's points.
    fn kept_out(&self, (top, bottom): (f64, f64)) -> Vec<(f64, f64)> {
        match &self.outline {
            Some(outline) => outline.kept_out(top, bottom),
            None => vec![(self.left, self.right)],
        }
    }

    /// The parts of `span`, from the start of a line to its end across the page, where text
    /// may go beside the object, from left to right, given the line's `edges`, by which the
    /// larger side is measured, and the parts the object keeps the line out of (`kept`,
    /// from [`Exclusion::kept_out`]).
    fn beside(
        &self,
        span: (f64, f64),
        (start, end): (f64, f64),
        kept: &[(f64, f64)],
        out: &mut Vec<(f64, f64)>,
    ) {
        let (Some(&(first, _)), Some(&(_, last))) = (kept.first(), kept.last()) else {
            // The line passes the outline's band without meeting the outline.
            out.push(span);
            return;
        };
        let (left, right) = match self.side {
            None => (false, false),
            Some(WrapSide::Left) => (true, false),
            Some(WrapSide::Right) => (false, true),
            // The larger side is measured beside the outline where the line meets it, so
            // that a line may take the other side than the line above it beside an
            // outline that leans: a hypothesis, as no Word render has an outline wrapped
            // on the larger side only.
            Some(WrapSide::Largest) => {
                let more_left = first - start >= end - last;
                (more_left, !more_left)
            }
            Some(WrapSide::BothSides) => (true, true),
        };
        let (from, to) = span;
        // The part right of the band starts no earlier than the part left of it ends, even
        // for a band whose sides cross, so that the two never overlap: a band splits at most
        // one of a line's parts, which keeps them one more than the bands at most, but for
        // the openings of an outline wrapped through, each a part of its own.
        let left_end = to.min(first);
        let right_start = from.max(last).max(left_end);
        if left && left_end > from {
            out.push((from, left_end));
        }
        // Text goes into the openings of an outline only where it may go on both sides of
        // it: a hypothesis, as Word's renders have no opening in an object wrapped on one
        // side only.
        if left && right {
            for pair in kept.windows(2) {
                if let [(_, opening), (closing, _)] = pair {
                    let (gap_start, gap_end) = (opening.max(from), closing.min(to));
                    if gap_end > gap_start {
                        out.push((gap_start, gap_end));
                    }
                }
            }
        }
        if right && to > right_start {
            out.push((right_start, to));
        }
    }
}

/// The outline of `object` of `document`, the top left corner of its frame of `size` at `at`,
/// that text goes around: its wrap polygon over its frame, turned as a picture is drawn turned
/// ([`rotation`]) about the middle of that, for an object wrapped tight or through whose polygon
/// has three points at least and [`MAX_OUTLINE_POINTS`] at most.
pub(crate) fn outline(
    document: &Document,
    object: &AnchoredObject,
    (size, (x, y)): (Size, (f64, f64)),
) -> Option<Outline> {
    let through = match object.wrap() {
        Wrap::Tight => false,
        Wrap::Through => true,
        _ => return None,
    };
    let polygon = object.wrap_polygon();
    if polygon.len() < 3 || polygon.len() > MAX_OUTLINE_POINTS {
        return None;
    }
    let (width, height) = (size.width().0, size.height().0);
    let distances = object.distances();
    let (sin, cos) = rotation(document, object.content()).to_radians().sin_cos();
    let (middle_x, middle_y) = (x + width / 2.0, y + height / 2.0);
    Some(Outline {
        points: polygon
            .iter()
            .map(|point| ((point.x() - 0.5) * width, (point.y() - 0.5) * height))
            .map(|(across, down)| {
                (
                    middle_x + across * cos - down * sin,
                    middle_y + across * sin + down * cos,
                )
            })
            .collect(),
        through,
        distances: (
            distances.left().0,
            distances.top().0,
            distances.right().0,
            distances.bottom().0,
        ),
    })
}

/// From `start` to `end`, down or across the page; where `end` is before `start`, an empty
/// band at `middle` (see `Exclusion::within`).
fn band(start: f64, end: f64, middle: f64) -> (f64, f64) {
    if start <= end {
        (start, end)
    } else {
        (middle, middle)
    }
}

/// The parts of a line between `edges`, its start and end across the page, that the
/// objects of `met` leave it, from left to right, at least [`LEAST_ROOM`] wide. Each part
/// an object leaves lies within the part it was cut from, so a part narrower than that
/// is dropped as soon as an object makes it, and later objects do not cut it further:
/// a line has no more parts than its width holds parts of that room, however many
/// openings the objects' outlines have.
fn parts(met: &[&Exclusion], edges: (f64, f64), line: (f64, f64)) -> Vec<(f64, f64)> {
    let mut spans = vec![edges];
    for exclusion in met {
        let kept = exclusion.kept_out(line);
        let mut next = Vec::with_capacity(spans.len() + 1);
        for &span in &spans {
            exclusion.beside(span, edges, &kept, &mut next);
        }
        next.retain(|&(from, to)| to - from >= LEAST_ROOM - EPSILON);
        spans = next;
    }
    spans
}

/// Where a line goes around floating objects: how far below the place it would start it
/// goes, and the parts of the page across it takes, from left to right, where they are
/// narrower than its edges; none where it keeps its edges.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Room {
    pub(crate) above: f64,
    pub(crate) spans: Vec<(f64, f64)>,
}

/// [`room_within`] with no indents: the line's edges are the column's.
#[cfg(test)]
pub(crate) fn room(exclusions: &[Exclusion], y: f64, height: f64, edges: (f64, f64)) -> Room {
    room_within(exclusions, y, height, edges, edges)
}

/// The room of a line `height` high whose top would be at `y` down the page, in a column
/// from `column.0` to `column.1` across it, whose indents leave the line `edges`, beside
/// `exclusions`: of every part at least [`LEAST_ROOM`] wide that the objects it meets leave
/// the column, what is between `edges` (the Word sweep of floating objects, rules b.2 and
/// b.3: the least room is measured to the column, a part the indent narrows further still
/// takes text). Where they leave it none, it goes below the band that ends first among
/// them, and is measured there again.
pub(crate) fn room_within(
    exclusions: &[Exclusion],
    y: f64,
    height: f64,
    column: (f64, f64),
    edges: (f64, f64),
) -> Room {
    // Indents past the column widen it.
    let column = (column.0.min(edges.0), column.1.max(edges.1));
    let mut top = y;
    // Each round goes below the bottom of a band the line met, so after as many rounds as
    // there are bands it meets none.
    for _ in 0..=exclusions.len() {
        let met: Vec<&Exclusion> = exclusions
            .iter()
            .filter(|exclusion| exclusion.meets(top, top + height))
            .collect();
        if met.is_empty() {
            break;
        }
        let mut spans = parts(&met, column, (top, top + height));
        for span in &mut spans {
            *span = (span.0.max(edges.0), span.1.min(edges.1));
        }
        spans.retain(|&(from, to)| to - from > EPSILON);
        if !spans.is_empty() {
            if spans == [edges] {
                spans.clear();
            }
            return Room {
                above: top - y,
                spans,
            };
        }
        let below = met
            .iter()
            .map(|exclusion| exclusion.bottom)
            .fold(f64::INFINITY, f64::min);
        // A band that ends no lower (by a number that is not one) moves the line no
        // further.
        if below.partial_cmp(&top) != Some(std::cmp::Ordering::Greater) {
            break;
        }
        top = below;
    }
    Room {
        above: top - y,
        spans: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(side: WrapSide, (left, right): (f64, f64), (top, bottom): (f64, f64)) -> Exclusion {
        Exclusion {
            top,
            bottom,
            left,
            right,
            side: Some(side),
            outline: None,
        }
    }

    #[test]
    fn an_object_keeps_text_out_of_its_frame_its_effects_and_its_distances() {
        use crate::ir::{
            Document, HorizontalAnchor, ImageData, ImageFormat, Insets, ObjectContent, Picture,
            Size, VerticalAnchor,
        };

        // A frame of 100 by 50 at (100, 200), with effects of 1, 2, 3 and 4 pt and distances
        // of 10, 20, 30 and 40 pt at the left, top, right and bottom.
        let mut document = Document::default();
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let insets = |left: f64, top: f64, right: f64, bottom: f64| {
            Insets::default()
                .with_left(Pt(left))
                .with_top(Pt(top))
                .with_right(Pt(right))
                .with_bottom(Pt(bottom))
        };
        let object = AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(100.0), Pt(50.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_effect_extent(insets(1.0, 2.0, 3.0, 4.0))
        .with_distances(insets(10.0, 20.0, 30.0, 40.0));
        assert_eq!(Exclusion::of(&object, (100.0, 200.0)), None);
        let square = object.clone().with_wrap(Wrap::Square);
        assert_eq!(
            Exclusion::of(&square, (100.0, 200.0)),
            Some(Exclusion {
                top: 178.0,
                bottom: 294.0,
                left: 89.0,
                right: 233.0,
                side: Some(WrapSide::BothSides),
                outline: None,
            })
        );
        let top_and_bottom = object.with_wrap(Wrap::TopAndBottom);
        assert_eq!(
            Exclusion::of(&top_and_bottom, (100.0, 200.0)).map(|exclusion| exclusion.side),
            Some(None)
        );
    }

    #[test]
    fn effects_that_take_more_than_the_frame_leave_an_empty_band_at_its_middle() {
        use crate::ir::{
            Document, HorizontalAnchor, ImageData, ImageFormat, Insets, ObjectContent, Picture,
            Size, VerticalAnchor,
        };

        // A frame of 10 by 20 at (100, 200): effects of -20 pt on every side take more than
        // it, across and down, so the band is empty at its middle, (105, 210); effects of
        // -2 pt leave it a band of 6 by 16 pt.
        let mut document = Document::default();
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let effects = |each: f64| {
            Insets::default()
                .with_left(Pt(each))
                .with_top(Pt(each))
                .with_right(Pt(each))
                .with_bottom(Pt(each))
        };
        let object = AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(10.0), Pt(20.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(Wrap::Square);
        let band = |each: f64| {
            let object = object.clone().with_effect_extent(effects(each));
            Exclusion::of(&object, (100.0, 200.0)).map(|e| (e.left, e.right, e.top, e.bottom))
        };
        assert_eq!(band(-20.0), Some((105.0, 105.0, 210.0, 210.0)));
        assert_eq!(band(-2.0), Some((102.0, 108.0, 202.0, 218.0)));
        // Distances that make up for the effects keep the band as they leave it.
        let distances = object
            .clone()
            .with_effect_extent(effects(-20.0))
            .with_distances(effects(15.0));
        assert_eq!(
            Exclusion::of(&distances, (100.0, 200.0)).map(|e| (e.left, e.right)),
            Some((105.0, 105.0))
        );
        let distances = distances.with_distances(effects(16.0));
        assert_eq!(
            Exclusion::of(&distances, (100.0, 200.0)).map(|e| (e.left, e.right)),
            Some((104.0, 106.0))
        );
    }

    #[test]
    fn bands_whose_sides_cross_leave_one_part_more_than_the_bands_at_most() {
        // Twenty bands whose left side is right of their right side, as negative effects
        // would make them without `Exclusion::of`: each leaves the parts beside it apart,
        // so a line beside all of them has two parts, not one for each way of taking a
        // side of each band.
        let crossed = square(WrapSide::BothSides, (220.0, 190.0), (0.0, 100.0));
        let met = vec![&crossed; 20];
        let edges = (72.0, 523.0);
        assert_eq!(
            parts(&met, edges, (0.0, 13.0)),
            [(72.0, 220.0), (220.0, 523.0)]
        );
        // Bands of every kind, crossed or not, in any order: the parts stay apart and in
        // order, one more than the bands at most.
        let bands: Vec<Exclusion> = (0..20)
            .map(|n| {
                let at = 80.0 + 20.0 * f64::from(n);
                let side = [
                    WrapSide::BothSides,
                    WrapSide::Left,
                    WrapSide::Right,
                    WrapSide::Largest,
                ][n as usize % 4];
                let (left, right) = if n % 3 == 0 {
                    (at + 30.0, at)
                } else {
                    (at, at + 5.0)
                };
                square(side, (left, right), (0.0, 100.0))
            })
            .collect();
        let met: Vec<&Exclusion> = bands.iter().rev().collect();
        let spans = parts(&met, edges, (0.0, 13.0));
        assert!(spans.len() <= met.len() + 1, "{spans:?}");
        assert!(
            spans.windows(2).all(|pair| match pair {
                [(a, b), (c, d)] => a < b && b <= c && c < d,
                _ => true,
            }),
            "{spans:?}"
        );
        // And `room` gives a line beside the twenty crossed bands at once those two parts.
        let crossed = vec![crossed; 20];
        assert_eq!(
            room(&crossed, 10.0, 12.0, edges),
            beside(&[(72.0, 220.0), (220.0, 523.0)])
        );
    }

    /// A comb wrapped through, from 50 to 250 across the page and from 0 to 600 down it:
    /// a bar along its top and teeth hanging from it, in `points` corners, its openings
    /// between the teeth.
    fn comb(points: usize) -> Exclusion {
        comb_at(points, 50.0, 200.0)
    }

    /// A comb as [`comb`] from `left` across the page, `width` wide.
    fn comb_at(points: usize, left: f64, width: f64) -> Exclusion {
        let teeth = (points - 3) / 4;
        let step = width / (2 * teeth) as f64;
        let mut corners = vec![(left, 0.0)];
        for tooth in 0..teeth {
            let (x0, x1) = (
                left + (2 * tooth) as f64 * step,
                left + (2 * tooth + 1) as f64 * step,
            );
            corners.extend([(x0, 600.0), (x1, 600.0), (x1, 30.0)]);
            if tooth + 1 < teeth {
                corners.push((left + (2 * tooth + 2) as f64 * step, 30.0));
            }
        }
        corners.extend([(left + width, 30.0), (left + width, 0.0)]);
        corners.truncate(points);
        Exclusion {
            top: 0.0,
            bottom: 600.0,
            left,
            right: left + width,
            side: Some(WrapSide::BothSides),
            outline: Some(Arc::new(Outline {
                points: corners,
                through: true,
                distances: (0.0, 0.0, 0.0, 0.0),
            })),
        }
    }

    #[test]
    fn a_line_beside_outlines_side_by_side_keeps_no_part_too_narrow_for_text() {
        // From the re-check of #678: 32 combs of 1023 points side by side, 12 pt wide each,
        // wrapped through. Each opening is a part of 0.02 pt; dropped as soon as a comb
        // makes it, they do not pile up for the next combs to cut, which took seconds a
        // line. The line has its parts left and right of the combs.
        let combs: Vec<Exclusion> = (0..32)
            .map(|n| comb_at(1023, 50.0 + 12.0 * f64::from(n), 12.0))
            .collect();
        let started = std::time::Instant::now();
        let mut lines = Vec::new();
        for n in 0..100 {
            lines.push(room(&combs, 40.0 + 2.5 * f64::from(n), 12.0, (0.0, 500.0)));
        }
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs_f64() < 5.0, "{elapsed:?}");
        assert!(
            lines.iter().all(|line| match line.spans.as_slice() {
                [(a, b), (c, d)] =>
                    (*a, *b, *d) == (0.0, 50.0, 500.0) && (433.9..434.0).contains(c),
                _ => false,
            }),
            "{:?}",
            lines.first()
        );
    }

    #[test]
    fn an_outline_is_worked_out_once_for_a_line_however_many_parts_it_has() {
        // From the re-check of #678: 10 frames 2 pt wide, 40 pt apart, cut each line into
        // 11 parts of 38 pt, and a comb of 1023 points wrapped through spans them all.
        // Worked out for each part, the comb's outline took 11 times as long; it is worked
        // out once for each line. 2000 lines.
        let mut objects: Vec<Exclusion> = (1..=10)
            .map(|n| {
                let at = 40.0 * f64::from(n);
                square(WrapSide::BothSides, (at, at + 2.0), (0.0, 600.0))
            })
            .collect();
        objects.push(comb_at(1023, 0.0, 480.0));
        let started = std::time::Instant::now();
        for n in 0..2000 {
            let line = room(&objects, 40.0 + 0.25 * f64::from(n), 0.25, (0.0, 500.0));
            assert!(line.spans.iter().all(|&(from, to)| to - from >= LEAST_ROOM));
        }
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs_f64() < 5.0, "{elapsed:?}");
    }

    #[test]
    fn a_line_beside_many_outlines_with_many_openings_takes_time_in_proportion_to_them() {
        // From the review of #678: 32 combs of 1023 points stacked, wrapped through. Each
        // opening became a part of the line, and every part worked the outline of every
        // object out again, which took minutes a line; the outline is worked out once for
        // each line and object, and the openings, narrower than the least room, take no
        // text. The line goes beside the combs, its parts left of them and right of their
        // last tooth, at 249.6.
        let combs = vec![comb(1023); 32];
        let started = std::time::Instant::now();
        let mut lines = Vec::new();
        for n in 0..20 {
            lines.push(room(&combs, 40.0 + 13.0 * f64::from(n), 12.0, (0.0, 500.0)));
        }
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs_f64() < 5.0, "{elapsed:?}");
        assert!(
            lines.iter().all(|line| match line.spans.as_slice() {
                [(a, b), (c, d)] => {
                    line.above == 0.0
                        && (*a, *b, *d) == (0.0, 50.0, 500.0)
                        && (249.6..249.7).contains(c)
                }
                _ => false,
            }),
            "{:?}",
            lines.first()
        );
    }

    /// A picture 108 pt square with `polygon` (shares of the frame), wrapped `wrap`, 9 pt
    /// from the text at its left and right, its frame's top left corner at `at`.
    fn polygon_at(wrap: Wrap, polygon: &[(f64, f64)], at: (f64, f64)) -> Exclusion {
        use crate::ir::{
            Document, HorizontalAnchor, ImageData, ImageFormat, Insets, ObjectContent, Picture,
            Size, VerticalAnchor, WrapPoint,
        };
        let mut document = Document::default();
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let object = AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(108.0), Pt(108.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(wrap)
        .with_wrap_polygon(
            polygon
                .iter()
                .map(|&(x, y)| WrapPoint::default().with_x(x).with_y(y)),
        )
        .with_distances(Insets::default().with_left(Pt(9.0)).with_right(Pt(9.0)));
        Exclusion::of(&object, at).expect("wraps")
    }

    #[test]
    fn a_line_below_a_band_is_measured_beside_the_outline_where_it_goes() {
        // From the review of #678: an object across the column from 0 to 20 pt and a
        // triangle pointing right, wrapped tight, at the margin from 0 to 108 pt. A line of
        // 13.44 pt at 0 has no room, goes below the band to 20 pt, and is measured beside
        // the triangle there: from 20 to 33.44 pt it reaches 72 + 108 × 33.44 / 54 = 138.88,
        // and the line starts 9 pt right of that, not beside the triangle at 0 to 13.44.
        let across = Exclusion {
            top: 0.0,
            bottom: 20.0,
            left: 60.0,
            right: 530.0,
            side: Some(WrapSide::BothSides),
            outline: None,
        };
        let triangle = polygon_at(
            Wrap::Tight,
            &[(0.0, 0.0), (0.0, 1.0), (1.0, 0.5), (0.0, 0.0)],
            (72.0, 0.0),
        );
        let room = room(&[across, triangle], 0.0, 13.44, (72.0, 523.3));
        assert_eq!(room.above, 20.0);
        assert!(
            matches!(room.spans.as_slice(), [(start, end)]
                if (start - 147.88).abs() < 0.01 && *end == 523.3),
            "{room:?}"
        );
    }

    #[test]
    fn a_picture_s_outline_turns_with_it_about_the_middle_of_its_frame() {
        use crate::ir::{
            Document, HorizontalAnchor, ImageData, ImageFormat, Insets, ObjectContent, Picture,
            Size, VerticalAnchor, WrapPoint,
        };
        // A triangle pointing right in a frame of 60 by 30 from 100 across and 200 down: from
        // its left side to the middle of its right one. The middle is at 130, 215.
        let turned = |format: ImageFormat, rotation: f64, mirrored: bool| {
            let mut document = Document::default();
            let image = document.add_image(ImageData::new(format, &b"not read here"[..]));
            let content = Picture::new(image)
                .with_rotation(rotation)
                .with_flip_horizontal(mirrored);
            let object = AnchoredObject::new(
                ObjectContent::Picture(content),
                Size::new(Pt(60.0), Pt(30.0)),
                HorizontalAnchor::default(),
                VerticalAnchor::default(),
            )
            .with_wrap(Wrap::Tight)
            .with_wrap_polygon(
                [(0.0, 0.0), (0.0, 1.0), (1.0, 0.5)]
                    .map(|(x, y)| WrapPoint::default().with_x(x).with_y(y)),
            )
            .with_distances(
                Insets::default()
                    .with_left(Pt(1.0))
                    .with_top(Pt(2.0))
                    .with_right(Pt(3.0))
                    .with_bottom(Pt(4.0)),
            );
            let at = (100.0, 200.0);
            let frame = (object.size(), at);
            Exclusion::within(&document, &object, frame, MAX_OUTLINE_POINTS).expect("wraps")
        };
        // The slanted sides of a triangle turned by 30 degrees: its left side leans right as it
        // goes up, and its point is lower.
        let half = 3.0_f64.sqrt() / 2.0;
        let by_30 = |x: f64, y: f64| (130.0 + x * half - y * 0.5, 215.0 + x * 0.5 + y * half);
        let upright = [(100.0, 200.0), (100.0, 230.0), (160.0, 215.0)];
        let (png, emf, wmf) = (&ImageFormat::Png, &ImageFormat::Emf, &ImageFormat::Wmf);
        for (format, rotation, mirrored, expected) in [
            (png, 0.0, false, upright),
            // These are drawn upright, whatever turns them.
            (emf, 90.0, false, upright),
            (wmf, 30.0, true, upright),
            // Clockwise: it points down.
            (
                png,
                90.0,
                false,
                [(145.0, 185.0), (115.0, 185.0), (130.0, 245.0)],
            ),
            // The polygon is not mirrored with the picture.
            (
                png,
                90.0,
                true,
                [(145.0, 185.0), (115.0, 185.0), (130.0, 245.0)],
            ),
            (
                png,
                -90.0,
                false,
                [(115.0, 245.0), (145.0, 245.0), (130.0, 185.0)],
            ),
            (
                png,
                30.0,
                false,
                [by_30(-30.0, -15.0), by_30(-30.0, 15.0), by_30(30.0, 0.0)],
            ),
        ] {
            let exclusion = turned(format.clone(), rotation, mirrored);
            let points = &exclusion.outline.as_ref().expect("an outline").points;
            assert!(
                points.len() == expected.len()
                    && points.iter().zip(&expected).all(|(got, want)| {
                        (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9
                    }),
                "{rotation}: {points:?}"
            );
            // The band is as wide and high as the turned outline, with the distances.
            let of = |least: fn(f64, f64) -> f64, across: bool| {
                expected
                    .map(|(x, y)| if across { x } else { y })
                    .into_iter()
                    .reduce(least)
                    .expect("points")
            };
            for (got, want) in [
                (exclusion.left, of(f64::min, true) - 1.0),
                (exclusion.top, of(f64::min, false) - 2.0),
                (exclusion.right, of(f64::max, true) + 3.0),
                (exclusion.bottom, of(f64::max, false) + 4.0),
            ] {
                assert!((got - want).abs() < 1e-9, "{rotation}: {exclusion:?}");
            }
        }
    }

    #[test]
    fn an_opening_takes_only_the_room_another_object_leaves_in_it() {
        // From the review of #678: an object wrapped square from 280 to 300 pt inside the
        // opening of a U wrapped through (its frame from 243.65 to 351.65 pt, the opening
        // from 266.15 to 329.15 pt): the opening's parts are those beside that object, each
        // within its part of the line, in order and apart.
        const U: [(f64, f64); 9] = [
            (0.0, 0.0),
            (0.0, 1.0),
            (1.0, 1.0),
            (1.0, 0.0),
            (0.875, 0.0),
            (0.875, 0.875),
            (0.125, 0.875),
            (0.125, 0.0),
            (0.0, 0.0),
        ];
        let inside = Exclusion {
            top: 0.0,
            bottom: 50.0,
            left: 280.0,
            right: 300.0,
            side: Some(WrapSide::BothSides),
            outline: None,
        };
        let through = polygon_at(Wrap::Through, &U, (243.65, 0.0));
        let spans = room(&[inside, through], 0.0, 13.44, (72.0, 523.3)).spans;
        assert!(
            spans.windows(2).all(|pair| match pair {
                [(_, end), (start, _)] => end <= start,
                _ => true,
            }),
            "parts overlap: {spans:?}"
        );
        assert!(
            spans.iter().all(|&(from, to)| to <= 280.0 || from >= 300.0),
            "a part over the object in the opening: {spans:?}"
        );
    }

    #[test]
    fn a_flat_outline_across_a_line_has_no_opening() {
        // An outline wrapped through that is a bar 1 pt high from 100 to 300 pt, within a
        // line from 35 to 48 pt: its edges along the bar keep the line out of all of it, so
        // that the line has parts left and right of it, and none over it.
        let bar = Exclusion {
            top: 40.0,
            bottom: 41.0,
            left: 100.0,
            right: 300.0,
            side: Some(WrapSide::BothSides),
            outline: Some(Arc::new(Outline {
                points: vec![(100.0, 40.0), (300.0, 40.0), (300.0, 41.0), (100.0, 41.0)],
                through: true,
                distances: (0.0, 0.0, 0.0, 0.0),
            })),
        };
        assert_eq!(
            room(&[bar], 35.0, 13.0, (0.0, 500.0)),
            beside(&[(0.0, 100.0), (300.0, 500.0)])
        );
    }

    #[test]
    fn a_line_meets_a_band_it_overlaps_by_more_than_rounding() {
        let band = square(WrapSide::BothSides, (0.0, 10.0), (100.0, 200.0));
        assert!(band.meets(199.0, 210.0));
        assert!(band.meets(90.0, 100.5));
        assert!(!band.meets(200.0, 210.0));
        assert!(!band.meets(90.0, 100.0));
        assert!(!band.meets(200.0 - 1e-9, 210.0));
    }

    /// The room of a line that keeps its edges.
    fn free() -> Room {
        Room {
            above: 0.0,
            spans: Vec::new(),
        }
    }

    /// The room of a line that takes `spans` where it would start.
    fn beside(spans: &[(f64, f64)]) -> Room {
        Room {
            above: 0.0,
            spans: spans.to_vec(),
        }
    }

    #[test]
    fn a_side_of_just_the_least_room_takes_text_whatever_the_sums_lose() {
        // 110.2 to 128.2 is 18, which the subtraction gives as a little less (the Word
        // sweep of floating objects, `S8-1450`).
        let edges = (110.2, 523.3);
        let object = square(WrapSide::Left, (128.2, 523.3), (0.0, 100.0));
        assert_eq!(
            room(&[object], 10.0, 12.0, edges),
            beside(&[(110.2, 128.2)])
        );
    }

    #[test]
    fn a_line_goes_on_the_side_its_object_allows_with_room_for_it() {
        // A column from 72 to 523, an object from 263 to 389 with its distances.
        let edges = (72.0, 523.0);
        let at = |side| {
            room(
                &[square(side, (263.0, 389.0), (0.0, 100.0))],
                10.0,
                12.0,
                edges,
            )
        };
        let (left, right) = ((72.0, 263.0), (389.0, 523.0));
        assert_eq!(at(WrapSide::Left), beside(&[left]));
        assert_eq!(at(WrapSide::Right), beside(&[right]));
        assert_eq!(at(WrapSide::Largest), beside(&[left]));
        assert_eq!(at(WrapSide::BothSides), beside(&[left, right]));
        // Below the band, or above it, the line keeps its edges.
        let band = [square(WrapSide::Left, (263.0, 389.0), (0.0, 100.0))];
        assert_eq!(room(&band, 100.0, 12.0, edges), free());
        assert_eq!(room(&band, -12.0, 12.0, edges), free());
        // An object outside the line's edges narrows nothing.
        let margin = [square(WrapSide::BothSides, (0.0, 60.0), (0.0, 100.0))];
        assert_eq!(room(&margin, 10.0, 12.0, edges), free());
    }

    #[test]
    fn a_line_beside_an_object_with_room_on_both_sides_takes_both() {
        // E-wrap-square case 03: a picture of 108 pt centred in the column from 72 to
        // 523.3, its frame from 243.65 to 351.65, 9 pt from the text on each side. Word's
        // lines beside it have a part from 72 that ends at 234.17, before 234.65, and one
        // from 360.67.
        let edges = (72.0, 523.3);
        let picture = square(WrapSide::BothSides, (234.65, 360.65), (85.44, 193.44));
        let parts = room(&[picture], 85.44, 13.44, edges);
        assert_eq!(parts, beside(&[(72.0, 234.65), (360.65, 523.3)]));
        // A side narrower than the least room takes no text: the line takes the other.
        let near = square(
            WrapSide::BothSides,
            (72.0 + LEAST_ROOM - 1.0, 360.65),
            (85.44, 193.44),
        );
        assert_eq!(
            room(&[near], 85.44, 13.44, edges),
            beside(&[(360.65, 523.3)])
        );
        // Two objects leave three parts, from left to right; the one only on the left of
        // the second leaves none right of it.
        let first = square(WrapSide::BothSides, (150.0, 200.0), (0.0, 100.0));
        let second = square(WrapSide::BothSides, (300.0, 350.0), (0.0, 100.0));
        assert_eq!(
            room(&[second, first.clone()], 10.0, 12.0, edges),
            beside(&[(72.0, 150.0), (200.0, 300.0), (350.0, 523.3)])
        );
        let left_only = square(WrapSide::Left, (300.0, 350.0), (0.0, 100.0));
        assert_eq!(
            room(&[first, left_only], 10.0, 12.0, edges),
            beside(&[(72.0, 150.0), (200.0, 300.0)])
        );
    }

    #[test]
    fn the_larger_of_two_sides_as_wide_is_the_left() {
        // A column from 72 to 524, an object from 248 to 348 with its distances: 176 pt on
        // each side. Where the larger side is taken, the left goes first.
        let edges = (72.0, 524.0);
        let object = [square(WrapSide::Largest, (248.0, 348.0), (0.0, 100.0))];
        assert_eq!(room(&object, 10.0, 12.0, edges), beside(&[(72.0, 248.0)]));
    }

    #[test]
    fn a_line_with_no_room_beside_an_object_goes_below_it() {
        let edges = (72.0, 523.0);
        // Top and bottom: below the band, even with room beside it.
        let top_and_bottom = Exclusion {
            side: None,
            ..square(WrapSide::BothSides, (250.0, 340.0), (50.0, 122.0))
        };
        let below = room(&[top_and_bottom], 40.0, 13.0, edges);
        assert_eq!(
            below,
            Room {
                above: 82.0,
                spans: Vec::new(),
            }
        );
        // Square, with less than the least room on each side.
        let wide = square(
            WrapSide::BothSides,
            (72.0 + LEAST_ROOM - 1.0, 523.0 - LEAST_ROOM + 1.0),
            (0.0, 30.0),
        );
        assert_eq!(
            room(std::slice::from_ref(&wide), 0.0, 13.0, edges).above,
            30.0
        );
        // A line that meets two bands at once with room beside neither goes below the one
        // that ends first, and there takes the room beside the other.
        let beside_it = square(WrapSide::BothSides, (72.0, 200.0), (0.0, 60.0));
        assert_eq!(
            room(&[beside_it, wide.clone()], 0.0, 13.0, edges),
            Room {
                above: 30.0,
                spans: vec![(200.0, 523.0)],
            }
        );
        // Below one band, the line meets another, beside which it has room.
        let lower = square(WrapSide::BothSides, (72.0, 200.0), (25.0, 60.0));
        assert_eq!(
            room(&[wide, lower], 0.0, 13.0, edges),
            Room {
                above: 30.0,
                spans: vec![(200.0, 523.0)],
            }
        );
    }

    /// A picture of 108 by 108 pt whose frame's top left corner is at `(x, 0)`, wrapped
    /// tight or `through` around the polygon of `points` (in Office's space of 21600 by
    /// 21600), 9 pt from text at the left and right and `above` and `below` it, as the
    /// pictures of `E-wrap-tight`.
    fn wrapped(x: f64, points: &[(f64, f64)], through: bool, distances: (f64, f64)) -> Exclusion {
        wrapped_on(WrapSide::BothSides, x, points, through, distances)
    }

    /// As [`wrapped`], text going on `side` only.
    fn wrapped_on(
        side: WrapSide,
        x: f64,
        points: &[(f64, f64)],
        through: bool,
        (above, below): (f64, f64),
    ) -> Exclusion {
        use crate::ir::{
            Document, HorizontalAnchor, ImageData, ImageFormat, Insets, ObjectContent, Picture,
            Size, VerticalAnchor, WrapPoint,
        };

        let mut document = Document::default();
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let object = AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(108.0), Pt(108.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(if through { Wrap::Through } else { Wrap::Tight })
        .with_wrap_side(side)
        .with_wrap_polygon(points.iter().map(|&(px, py)| {
            WrapPoint::default()
                .with_x(px / 21600.0)
                .with_y(py / 21600.0)
        }))
        .with_distances(
            Insets::default()
                .with_left(Pt(9.0))
                .with_top(Pt(above))
                .with_right(Pt(9.0))
                .with_bottom(Pt(below)),
        );
        Exclusion::of(&object, (x, 0.0)).unwrap()
    }

    /// The parts of the column from 72 to 523.3 pt that a line of 13.44 pt, the `n`th of
    /// a paragraph whose top is the picture's, takes beside `exclusion`.
    fn line(exclusion: &Exclusion, n: u32) -> Vec<(f64, f64)> {
        let top = 13.44 * f64::from(n);
        room(std::slice::from_ref(exclusion), top, 13.44, (72.0, 523.3)).spans
    }

    fn close(found: &[(f64, f64)], expected: &[(f64, f64)]) -> bool {
        found.len() == expected.len()
            && found
                .iter()
                .zip(expected)
                .all(|(a, b)| (a.0 - b.0).abs() < 0.3 && (a.1 - b.1).abs() < 0.3)
    }

    #[test]
    fn text_wrapped_tight_goes_around_the_outline_from_its_leftmost_to_its_rightmost_point() {
        // E-wrap-tight case 03: a triangle pointing right, from the picture's left edge to
        // the middle of its right edge, at the left margin. Word starts each line beside it
        // its distance (9 pt) past the outline where the line reaches furthest: the bottom
        // of the lines in the upper half, the top of those in the lower half.
        let triangle = wrapped(
            72.0,
            &[(0.0, 0.0), (0.0, 21600.0), (21600.0, 10800.0), (0.0, 0.0)],
            false,
            (0.0, 0.0),
        );
        let word = [
            107.90, 134.78, 161.54, 188.45, 189.05, 162.74, 135.86, 108.98, 82.22,
        ];
        for (n, start) in (0..).zip(word) {
            let found = line(&triangle, n);
            assert!(close(&found, &[(start, 523.3)]), "line {n}: {found:?}");
        }
        // The tenth line is below the triangle and takes the whole column.
        assert_eq!(line(&triangle, 9), []);
        // E-wrap-tight case 05: the middle half of the picture keeps out only the lines that
        // reach from 27 to 81 pt down it, its distance past its right edge (162 pt). The 18 pt
        // left of it hold no word of the case, whose lines start at 162 pt.
        let middle = wrapped(
            72.0,
            &[
                (5400.0, 5400.0),
                (5400.0, 16200.0),
                (16200.0, 16200.0),
                (16200.0, 5400.0),
                (5400.0, 5400.0),
            ],
            false,
            (0.0, 0.0),
        );
        let taken: Vec<Vec<(f64, f64)>> = (0..8).map(|n| line(&middle, n)).collect();
        assert_eq!(taken[..2], [vec![], vec![]]);
        for (n, found) in taken.iter().enumerate().take(7).skip(2) {
            let sides = [(72.0, 90.0), (162.0, 523.3)];
            assert!(close(found, &sides), "line {n}: {found:?}");
        }
        assert_eq!(taken[7], []);
    }

    #[test]
    fn text_wrapped_through_goes_into_the_openings_of_the_outline() {
        // E-wrap-tight cases 07 and 08: a U open at the top, its arms an eighth of the
        // picture wide, centred in the column (the frame from 243.65 to 351.65). Tight, a
        // line beside it takes the parts left and right of the whole U; through, also the
        // opening between the arms, its distance from each.
        let u = [
            (0.0, 0.0),
            (0.0, 21600.0),
            (21600.0, 21600.0),
            (21600.0, 0.0),
            (18900.0, 0.0),
            (18900.0, 18900.0),
            (2700.0, 18900.0),
            (2700.0, 0.0),
            (0.0, 0.0),
        ];
        let tight = wrapped(243.65, &u, false, (0.0, 0.0));
        let through = wrapped(243.65, &u, true, (0.0, 0.0));
        let outside = [(72.0, 234.65), (360.65, 523.3)];
        let opening = (266.15, 329.15);
        for n in 0..6 {
            assert!(close(&line(&tight, n), &outside), "line {n}");
            let found = line(&through, n);
            assert!(
                close(&found, &[outside[0], opening, outside[1]]),
                "line {n}: {found:?}"
            );
        }
        // A line that reaches the U's bottom bar has no opening to go into.
        assert!(close(&line(&through, 7), &outside));
    }

    #[test]
    fn an_outline_keeps_its_distances_above_and_below() {
        // E-wrap-tight case 06: the whole picture with 18 pt above and below. Word wraps
        // the line that ends within 18 pt above the picture, and the line that starts
        // within 18 pt below it.
        let whole = [
            (0.0, 0.0),
            (0.0, 21600.0),
            (21600.0, 21600.0),
            (21600.0, 0.0),
            (0.0, 0.0),
        ];
        let distant = wrapped(72.0, &whole, false, (18.0, 18.0));
        let beside = [(189.0, 523.3)];
        let at = |top: f64| room(std::slice::from_ref(&distant), top, 13.44, (72.0, 523.3)).spans;
        assert!(close(&at(-13.44), &beside));
        assert_eq!(at(-13.44 - 18.0), []);
        assert!(close(&at(108.0 + 17.0), &beside));
        assert_eq!(at(108.0 + 18.0), []);
    }

    const WHOLE: [(f64, f64); 5] = [
        (0.0, 0.0),
        (0.0, 21600.0),
        (21600.0, 21600.0),
        (21600.0, 0.0),
        (0.0, 0.0),
    ];

    #[test]
    fn the_distance_above_an_outline_keeps_the_text_above_it_and_the_distance_below_the_text_below()
    {
        // 18 pt above the whole picture and none below: the line ending within 18 pt above
        // it goes beside it, the line starting 5 pt below it does not; and the other way.
        let beside = [(189.0, 523.3)];
        let at = |exclusion: &Exclusion, top: f64| {
            room(std::slice::from_ref(exclusion), top, 13.44, (72.0, 523.3)).spans
        };
        let above = wrapped(72.0, &WHOLE, false, (18.0, 0.0));
        assert!(close(&at(&above, -13.44 - 10.0), &beside));
        assert_eq!(at(&above, 113.0), []);
        let below = wrapped(72.0, &WHOLE, false, (0.0, 18.0));
        assert_eq!(at(&below, -13.44 - 10.0), []);
        assert!(close(&at(&below, 113.0), &beside));
    }

    #[test]
    fn text_wrapped_through_a_polygon_without_openings_goes_beside_it_only() {
        // The whole picture wrapped through has no opening: a line beside it takes the part
        // right of it only, not one between its left and right edges.
        let whole = wrapped(72.0, &WHOLE, true, (0.0, 0.0));
        for n in 0..8 {
            assert!(close(&line(&whole, n), &[(189.0, 523.3)]), "line {n}");
        }
    }

    #[test]
    fn text_goes_into_an_opening_only_where_the_object_lets_it_go_on_both_sides() {
        // The U of case 08 wrapped through, but with text on its left only: no opening.
        let u = [
            (0.0, 0.0),
            (0.0, 21600.0),
            (21600.0, 21600.0),
            (21600.0, 0.0),
            (18900.0, 0.0),
            (18900.0, 18900.0),
            (2700.0, 18900.0),
            (2700.0, 0.0),
            (0.0, 0.0),
        ];
        let left = wrapped_on(WrapSide::Left, 243.65, &u, true, (0.0, 0.0));
        assert!(close(&line(&left, 0), &[(72.0, 234.65)]));
    }

    #[test]
    fn an_object_goes_around_its_frame_without_an_outline_of_three_to_the_most_points() {
        // Two points make no outline; nor do more than the most, which an outline of as
        // many as the most still is.
        assert!(
            wrapped(72.0, &WHOLE[..2], false, (0.0, 0.0))
                .outline
                .is_none()
        );
        assert!(
            wrapped(72.0, &WHOLE[..3], false, (0.0, 0.0))
                .outline
                .is_some()
        );
        let many = |count: usize| -> Vec<(f64, f64)> {
            let mut points = vec![(0.0, 0.0), (0.0, 21600.0), (21600.0, 21600.0)];
            let along = count - points.len();
            points.extend((0..along).map(|k| {
                let x = 21600.0 * (1.0 - k as f64 / along as f64);
                (x, 0.0)
            }));
            points
        };
        let most = wrapped(72.0, &many(MAX_OUTLINE_POINTS), false, (0.0, 0.0));
        assert_eq!(
            most.outline.map(|outline| outline.points.len()),
            Some(MAX_OUTLINE_POINTS)
        );
        let more = wrapped(72.0, &many(MAX_OUTLINE_POINTS + 1), false, (0.0, 0.0));
        assert!(more.outline.is_none());
        // Around the frame, with its distances (9 pt at the left and right).
        assert_eq!(
            (more.left, more.right, more.top, more.bottom),
            (63.0, 189.0, 0.0, 108.0)
        );
    }
}
