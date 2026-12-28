//! Tables with spacing between their cells (`w:tblCellSpacing`): each cell is a box of its
//! own that stands apart from the others and from the outline round the table.
//!
//! The gap between two cells, across and down, is twice the value written, since each of the
//! two keeps the value on its side (Rich Text Format specification 1.9.1, `\trspdl` and its
//! like for the other sides: the spacing between adjacent cells "is equal to the sum" of both).
//! The grid lines run in the middle of the gaps, and at the table's edges round "all cell
//! spacing" ([MS-DOC] 2.9.321), "out to the outer border" (2.9.322), which lies inside them, as
//! the widths below show: the gaps come out of the cells, and the columns keep their widths. So
//! Word writes them: in two tables it saved, the preferred width of a cell, which [MS-DOC]
//! 2.9.313 has without the spacing, is twice the value less than its column, and three times
//! the value less in the first and the last column, which leaves the gap between two cells at
//! the table's edge too; and the columns of three tables as wide as their page's text, in modes
//! before Word 2013, are together as wide as the text, the first cell's start margin, the last
//! one's end margin, four times the value and both outer borders. The only column of a table in
//! LibreOffice's `floattable-del-empty` is as wide as the picture in it, the margins of its
//! cell and four times the value.
//!
//! In such a table all the borders of the cells and the outer ones of the table are drawn
//! (MS-OI29500 2.1.169 a): the outline round the table, and a frame inside the edges of each
//! box, whose sides are the cell's own borders or, where it has none, the table's borders
//! between cells. The table's shading fills the gaps alone (MS-OI29500 2.1.143 a), a cell's its
//! box.
//!
//! That Word leaves the same gap between two rows, and each of the borders above and below it its
//! room, its own page breaks show in Apache POI's `bib-chernigovka.netdo.ru_download_docs_17459`
//! (Word 2013's mode): a table of some 280 rows with a spacing of 0.75 pt and borders of 0.75 pt
//! starts each of its 14 pages with the row Word marked there, as it does not with 0.8 pt or with
//! 0.6 pt.
//!
//! No reference render shows such a table yet, so the rest are hypotheses:
//!
//! - A cell's own border is drawn whatever the table's border between cells there weighs.
//!   Microsoft's notes may mean the heavier of the two: with spacing the table's inside borders
//!   "may still conflict with cell borders", resolved as between two cells (MS-OI29500 2.1.150
//!   a and b, on Part 1, §17.4.38; 2.1.151 on §17.4.39), and the look of `insideH` and `insideV`
//!   "is still subject to the conflict resolution algorithm" (2.1.136 a and 2.1.138 a).
//! - The gap above the first row and below the last is that between two rows.
//! - A row of an exact height holds the gap above it in that height, as it does the border there
//!   ([`Prepared::heights`]), while one of a least height has it, and the borders of its boxes,
//!   besides.
//! - A cell's text starts at its margin from the side of its box, over the border there, but
//!   below the thickest top border of its row's boxes, and ends above its box's bottom border.
//! - A cell at the edge of the table takes the borders between cells for its sides there too,
//!   and a merged one those of its first cell, and at the bottom that of its last.
//! - Where a row starts or ends further in or out than the one above it, the outline goes round
//!   the wider one, in the room beside the narrower.
//! - A page that ends between two rows, or inside one, keeps the gap below what it shows, and the
//!   next the gap above what goes on, repeated header rows included, both open: the outline is
//!   closed only above the table's first row and below its last, and there on every page such a
//!   row is cut over. A table in a cell has the gap above what goes on as it is between the two
//!   rows, with the outline round the wider.

use std::collections::HashMap;
use std::ops::Range;

use officewright_core::{Color, Pt};

use super::{Above, Merge, Placed, Prepared, border_line, inherit};
use crate::borders;
use crate::display::{DisplayItem, Point};
use crate::fonts::Fonts;
use crate::ir::{Border, BorderSide, BorderStyle, Cell, CellBorders};

/// The borders of a box: of the outline of the table, or of the frame of a cell.
#[derive(Clone, Copy, Default)]
struct Frame {
    top: Option<Border>,
    start: Option<Border>,
    bottom: Option<Border>,
    end: Option<Border>,
}

/// Rows of a band as its page shows them: which, their tops with the bottom of the last, and
/// the band's bottom with the room below it; whether that room is drawn with them
/// ([`Prepared::paint_borders`]), and what is above them.
pub(super) type Shown<'a> = (Range<usize>, &'a [f64], f64, bool, &'a Above);

/// Where a border ends: at `at`, or at the stroke of the `other` border it meets in a corner
/// there, whose strokes lie one after the other from `at` on, towards `toward`, 1 or -1.
#[derive(Clone, Copy)]
struct End {
    at: f64,
    toward: f64,
    other: Option<Border>,
}

impl End {
    /// An end that meets no border.
    fn plain(at: f64) -> Self {
        Self {
            at,
            toward: 1.0,
            other: None,
        }
    }

    /// Where stroke `stroke` from the outside ends: at the same stroke of the other border.
    fn of(self, stroke: usize) -> f64 {
        let Some(other) = self.other else {
            return self.at;
        };
        let offsets = strokes(&other);
        let offset = offsets.get(stroke).or(offsets.last()).copied();
        self.at + self.toward * offset.unwrap_or(0.0) * other.width().0
    }
}

/// Whether a border of `style`, which is drawn as several lines where cells share their borders,
/// is one line as wide as the border here: what Word draws in a table with spacing is not known
/// (#1097). A double one is two lines here too.
pub(super) fn one_line(style: BorderStyle) -> bool {
    style != BorderStyle::Double
        && borders::strokes(&Border::default().with_style(style), |width| width).several()
}

/// The width of a stroke of `border`, if it is a double one.
fn double(border: Option<&Border>) -> Option<f64> {
    border
        .filter(|border| border.style() == BorderStyle::Double)
        .map(|border| border.width().0)
}

/// How far each stroke of `border` starts from its outer edge, in widths of a stroke.
fn strokes(border: &Border) -> &'static [f64] {
    if double(Some(border)).is_some() {
        &[0.0, 2.0]
    } else {
        &[0.0]
    }
}

/// How far `border` reaches from its outer edge to its inner one: two lines and the gap between
/// them for a double one, else one line ([`one_line`]). `officewright-doc` takes the same off the
/// width of a cell's text (`spaced` in its `layout/table.rs`).
fn reach(border: Option<Border>) -> f64 {
    border.map_or(0.0, |border| {
        double(Some(&border)).map_or(border.width().0, |width| width * 3.0)
    })
}

/// How far the inner stroke of a double border starts from its outer edge: what is in it, the
/// gap of the border, has no shading, as [`Prepared::paint_cell_shading`] says.
fn near(border: Option<Border>) -> f64 {
    double(border.as_ref()).map_or(0.0, |width| width * 2.0)
}

/// The border `side` draws.
fn line(side: BorderSide) -> Option<Border> {
    match side {
        BorderSide::Line(border) if border.width().0 > 0.0 => Some(border),
        _ => None,
    }
}

/// Draws `border`, whose outer edge is at `edge` and whose strokes lie from there on towards
/// `inward`, 1 or -1, from one of `ends` to the other: along the page where `along`, else down
/// it.
fn draw(
    border: Option<Border>,
    (edge, inward): (f64, f64),
    along: bool,
    ends: (End, End),
    items: &mut Vec<DisplayItem>,
) {
    let Some(border) = border else {
        return;
    };
    for (stroke, offset) in strokes(&border).iter().enumerate() {
        let middle = edge + inward * (offset + 0.5) * border.width().0;
        let (from, to) = (ends.0.of(stroke), ends.1.of(stroke));
        if to <= from {
            continue;
        }
        if along {
            border_line(&border, (from, middle), (to, middle), items);
        } else {
            border_line(&border, (middle, from), (middle, to), items);
        }
    }
}

/// Fills from `left` to `right` and from `top` to `bottom`, if that is anything.
fn fill(
    color: Color,
    (left, right): (f64, f64),
    (top, bottom): (f64, f64),
    items: &mut Vec<DisplayItem>,
) {
    if right > left && bottom > top {
        items.push(DisplayItem::Rect {
            at: Point {
                x: Pt(left),
                y: Pt(top),
            },
            width: Pt(right - left),
            height: Pt(bottom - top),
            color,
        });
    }
}

impl Frame {
    /// Draws the frame along the edges of the box from `left` to `right` and from `top` to
    /// `bottom`, inside it.
    fn paint(
        &self,
        (left, right): (f64, f64),
        (top, bottom): (f64, f64),
        items: &mut Vec<DisplayItem>,
    ) {
        if right <= left || bottom <= top {
            return;
        }
        let end = |at, toward, other| End { at, toward, other };
        let beside = (end(left, 1.0, self.start), end(right, -1.0, self.end));
        let down = (end(top, 1.0, self.top), end(bottom, -1.0, self.bottom));
        draw(self.top, (top, 1.0), true, beside, items);
        draw(self.start, (left, 1.0), false, down, items);
        draw(self.end, (right, -1.0), false, down, items);
        draw(self.bottom, (bottom, -1.0), true, beside, items);
    }
}

impl<'d> Prepared<'d, '_> {
    /// Whether the cells of the table stand apart.
    pub(super) fn spaced(&self) -> bool {
        self.gap() > 0.0
    }

    /// The gap between two cells, and between a cell and the outline of the table: 0 where
    /// cells share their borders.
    pub(super) fn gap(&self) -> f64 {
        2.0 * self.table.props().cell_spacing().0.max(0.0)
    }

    /// How far the box of a cell at the table's start and at its end is from the grid line
    /// there, the gap and the table's outer border: nothing in a table whose cells share their
    /// borders.
    pub(super) fn outer_insets(&self) -> (f64, f64) {
        if !self.spaced() {
            return (0.0, 0.0);
        }
        let outline = self.outline();
        (
            self.gap() + reach(outline.start),
            self.gap() + reach(outline.end),
        )
    }

    /// The room above each row and below the last: the gap, and the table's outer border above
    /// the first and below the last.
    pub(super) fn spaced_rooms(&self) -> Vec<f64> {
        let outline = self.outline();
        let mut rooms = vec![self.gap(); self.rows.len() + 1];
        if let Some(first) = rooms.first_mut() {
            *first += reach(outline.top);
        }
        if let Some(last) = rooms.last_mut() {
            *last += reach(outline.bottom);
        }
        rooms
    }

    /// How far the box of `placed`, a cell of row `row`, is from the grid lines of its columns,
    /// at its start and at its end: half the gap from another cell, whose box takes the other
    /// half, and all of it from the outline of the table.
    pub(super) fn insets(&self, row: usize, placed: &Placed) -> (f64, f64) {
        if !self.spaced() {
            return (0.0, 0.0);
        }
        let half = self.gap() / 2.0;
        let outer = self.outer_insets();
        let columns = self.extent(row);
        let at_start = columns.start == placed.columns.start;
        let at_end = columns.end == placed.columns.end;
        (
            if at_start { outer.0 } else { half },
            if at_end { outer.1 } else { half },
        )
    }

    /// The columns from the first cell of row `row` to its last: none for a row without cells.
    fn extent(&self, row: usize) -> Range<usize> {
        let cells = self.rows.get(row).map_or(&[][..], Vec::as_slice);
        match (cells.first(), cells.last()) {
            (Some(first), Some(last)) => first.columns.start..last.columns.end,
            _ => 0..0,
        }
    }

    /// The left and right edge of the box of `placed`, a cell of row `row` between the grid
    /// lines `left` and `right`: a cell its insets leave no room is a line between them.
    pub(super) fn box_edges(
        &self,
        row: usize,
        placed: &Placed,
        (left, right): (f64, f64),
    ) -> (f64, f64) {
        let (start, end) = self.insets(row, placed);
        let (from, to) = (left + start, right - end);
        if from <= to {
            return (from, to);
        }
        let middle = ((from + to) / 2.0).max(left).min(right);
        (middle, middle)
    }

    /// The outer borders of the table.
    fn outline(&self) -> Frame {
        let borders = self.table.props().borders();
        Frame {
            top: line(borders.top()),
            start: line(borders.start()),
            bottom: line(borders.bottom()),
            end: line(borders.end()),
        }
    }

    /// The frame of `placed`, a cell of row `row`.
    fn frame(&self, row: usize, placed: &Placed) -> Frame {
        let table = self.table.props().borders();
        let borders = |cell: Option<&Cell>| cell.map_or_else(CellBorders::default, Cell::borders);
        let first = borders(self.cell(row, placed.cell));
        let last = borders(self.last_cell(row, placed));
        let side = |side, inside| line(inherit(side, false, BorderSide::None, inside));
        Frame {
            top: side(first.top(), table.inside_horizontal()),
            start: side(first.start(), table.inside_vertical()),
            bottom: side(last.bottom(), table.inside_horizontal()),
            end: side(first.end(), table.inside_vertical()),
        }
    }

    /// The last of the cells merged down into `placed` of row `row`, or itself.
    fn last_cell(&self, row: usize, placed: &Placed) -> Option<&'d Cell> {
        let Merge::Spans(count) = placed.merge else {
            return self.cell(row, placed.cell);
        };
        let row = (row + count).saturating_sub(1);
        let cells = self.rows.get(row)?;
        let start = placed.columns.start;
        let index = cells.partition_point(|cell| cell.columns.start < start);
        self.cell(row, cells.get(index)?.cell)
    }

    /// The room the top borders of the boxes of row `row` take above its text: that of the
    /// thickest of them; nothing in a table whose cells share their borders.
    pub(super) fn frame_above(&self, row: usize) -> f64 {
        self.frame_room(row, |merge| merge != Merge::Continues, |frame| frame.top)
    }

    /// The room the bottom borders of the boxes of row `row` take, those of merged cells left
    /// out: that of the thickest of them; nothing in a table whose cells share their borders.
    pub(super) fn frame_below(&self, row: usize) -> f64 {
        self.frame_room(row, |merge| merge == Merge::Single, |frame| frame.bottom)
    }

    /// The thickest border on the side `side` gives of the boxes of row `row` that merge as
    /// `counts` says.
    fn frame_room(
        &self,
        row: usize,
        counts: fn(Merge) -> bool,
        side: fn(Frame) -> Option<Border>,
    ) -> f64 {
        if !self.spaced() {
            return 0.0;
        }
        let cells = self.rows.get(row).into_iter().flatten();
        cells
            .filter(|placed| counts(placed.merge))
            .map(|placed| reach(side(self.frame(row, placed))))
            .fold(0.0, f64::max)
    }

    /// The room the bottom border of the box of `placed`, a cell of row `row`, takes below its
    /// text; nothing in a table whose cells share their borders.
    pub(super) fn own_frame_below(&self, row: usize, placed: &Placed) -> f64 {
        if self.spaced() {
            reach(self.frame(row, placed).bottom)
        } else {
            0.0
        }
    }

    /// The shading of the box of `placed`, a cell of row `row`, from `top` to `bottom`.
    pub(super) fn paint_box_shading(
        &self,
        (row, placed): (usize, &Placed),
        (top, bottom): (f64, f64),
        color: Color,
        items: &mut Vec<DisplayItem>,
    ) {
        let frame = self.frame(row, placed);
        let (left, right) = self.cell_edges(row, placed);
        let across = (left + near(frame.start), right - near(frame.end));
        let down = (top + near(frame.top), bottom - near(frame.bottom));
        fill(color, across, down, items);
    }

    /// The table's shading in the gaps of the rows `shown`: above each row but where a merged
    /// cell goes on through the gap, beside its boxes, and below the last, whose gap a page keeps
    /// whatever comes next. So the rows of the next band shade the gap above them only where
    /// they reach past the last row of this one: shading drawn after the frames it touches would
    /// hide thin ones, as viewers colour every pixel an area touches.
    pub(super) fn paint_gaps(
        &self,
        (rows, tops, bottom, _, above): Shown<'_>,
        items: &mut Vec<DisplayItem>,
        fonts: &mut Fonts<'_>,
    ) {
        let Some(color) = self.table_background(fonts) else {
            return;
        };
        let outline = self.outline();
        let edges = |columns: &Range<usize>| self.inside_outline(columns);
        let top = |offset: usize| tops.get(offset).copied().unwrap_or(bottom);
        // The boxes of merged cells, by their first columns: in the rows below its first, which
        // may start and end elsewhere, a merged cell has the box of the first.
        let mut merged: HashMap<usize, (f64, f64)> = HashMap::new();
        for (offset, row) in rows.clone().enumerate() {
            let columns = self.extent(row);
            if columns.is_empty() {
                continue;
            }
            let (left, right) = edges(&columns);
            let gap = top(offset) + self.thickness(row);
            let from = gap
                - self.gap()
                - if row == 0 {
                    reach(outline.top) - near(outline.top)
                } else {
                    0.0
                };
            let mut upper = (left, right);
            if let Some(beside) = self.shown_above(rows.start, row, above) {
                let (start, end) = edges(&self.extent(beside));
                if offset == 0 {
                    fill(color, (left, right.min(start)), (from, gap), items);
                    upper.0 = left.max(end);
                } else {
                    // A merged cell ties the two rows, so they have its columns in common.
                    upper = (left.min(start), right.max(end));
                }
            }
            // From box to box, in the gap above the row and beside its boxes.
            let mut at = (upper.0, left);
            for placed in self.rows.get(row).into_iter().flatten() {
                let own = self.cell_edges(row, placed);
                let (start, end) = match placed.merge {
                    Merge::Single => own,
                    Merge::Spans(_) => {
                        merged.insert(placed.columns.start, own);
                        own
                    }
                    Merge::Continues => {
                        let (start, end) =
                            merged.get(&placed.columns.start).copied().unwrap_or(own);
                        fill(color, (at.0, start), (from, gap), items);
                        at.0 = end;
                        (start, end)
                    }
                };
                fill(color, (at.1, start), (gap, top(offset + 1)), items);
                at.1 = end;
            }
            fill(color, (at.0, upper.1), (from, gap), items);
            fill(color, (at.1, right), (gap, top(offset + 1)), items);
        }
        if let Some(last) = rows.end.checked_sub(1) {
            let columns = self.extent(last);
            let from = top(rows.len());
            let to = if rows.end == self.rows.len() {
                bottom - near(outline.bottom)
            } else {
                from + self.gap()
            };
            if !columns.is_empty() {
                fill(color, edges(&columns), (from, to), items);
            }
        }
    }

    /// The table's shading in the gap above band `band` as the band before it draws it
    /// ([`Self::paint_gaps`]), from the top of `band`: what a page that starts with `band` lacks
    /// where the bands are drawn before pages cut them. None for the first band and in a table
    /// without spacing or shading.
    pub(super) fn opening(&self, band: usize, fonts: &mut Fonts<'_>) -> Option<DisplayItem> {
        let above = self.last_row(band.checked_sub(1)?)?;
        let color = self.table_background(fonts)?;
        let mut items = Vec::new();
        let across = self.inside_outline(&self.extent(above));
        fill(color, across, (0.0, self.gap()), &mut items);
        items.pop()
    }

    /// The inner edges of the outline beside a row over `columns`.
    fn inside_outline(&self, columns: &Range<usize>) -> (f64, f64) {
        let outline = self.outline();
        (
            self.line_x(columns.start) + near(outline.start),
            self.line_x(columns.end) - near(outline.end),
        )
    }

    /// The row right above row `row` on its page, of a band from `first` on under `above`.
    fn shown_above(&self, first: usize, row: usize, above: &Above) -> Option<usize> {
        if row > first {
            row.checked_sub(1)
        } else {
            above.row
        }
    }

    /// The frames of the boxes of the rows `shown`, and the outline beside them, above them
    /// and, where they are closed, below them.
    pub(super) fn paint_frames(
        &self,
        (rows, tops, bottom, closed, above): Shown<'_>,
        items: &mut Vec<DisplayItem>,
    ) {
        let top = |offset: usize| tops.get(offset).copied().unwrap_or(bottom);
        for (offset, row) in rows.clone().enumerate() {
            for placed in self.rows.get(row).into_iter().flatten() {
                let count = match placed.merge {
                    Merge::Single => 1,
                    Merge::Spans(count) => count,
                    Merge::Continues => continue,
                };
                let down = (
                    top(offset) + self.thickness(row),
                    top((offset + count).min(rows.len())),
                );
                let across = self.cell_edges(row, placed);
                self.frame(row, placed).paint(across, down, items);
            }
            let above = self.shown_above(rows.start, row, above);
            self.paint_outline((above, Some(row)), (top(offset), top(offset + 1)), items);
        }
        if closed {
            let last = rows.end.checked_sub(1);
            self.paint_outline((last, None), (top(rows.len()), bottom), items);
        }
    }

    /// The outline in the room between the rows `above` and `below` that a page shows one under
    /// the other, from `top` on, and beside the lower one down to `end`; without a lower one,
    /// the room ends there.
    fn paint_outline(
        &self,
        (above, below): (Option<usize>, Option<usize>),
        (top, end): (f64, f64),
        items: &mut Vec<DisplayItem>,
    ) {
        let outline = self.outline();
        let edges = |row: usize| {
            let columns = self.extent(row);
            (!columns.is_empty()).then(|| (self.line_x(columns.start), self.line_x(columns.end)))
        };
        let first = below == Some(0);
        let last = below.is_none() && above.is_some_and(|above| above + 1 == self.rows.len());
        let (above, below) = (above.and_then(edges), below.and_then(edges));
        // The outer edges of a top border above the gap, and of a bottom border below it.
        let gap = top + self.gap() + if first { reach(outline.top) } else { 0.0 };
        let upper = gap - self.gap() - reach(outline.top);
        let lower = gap + reach(outline.bottom);
        let opens = End {
            at: upper,
            toward: 1.0,
            other: outline.top,
        };
        let closes = End {
            at: lower,
            toward: -1.0,
            other: outline.bottom,
        };
        let apart = match (above, below) {
            (Some(above), Some(below)) => above.1 <= below.0 || below.1 <= above.0,
            _ => false,
        };
        let corners = |(left, right): (f64, f64)| {
            let end = |at, toward, other| End { at, toward, other };
            (end(left, 1.0, outline.start), end(right, -1.0, outline.end))
        };
        if let Some(below) = below.filter(|_| first || apart) {
            draw(outline.top, (upper, 1.0), true, corners(below), items);
        }
        if let Some(above) = above.filter(|_| last || apart) {
            draw(outline.bottom, (lower, -1.0), true, corners(above), items);
        }
        for (side, inward) in [(outline.start, 1.0), (outline.end, -1.0)] {
            let at = |row: (f64, f64)| if inward > 0.0 { row.0 } else { row.1 };
            let (above, below) = (above.map(at), below.map(at));
            // How much further in the lower row is.
            let inside = match (above, below) {
                (Some(above), Some(below)) => inward * (below - above),
                _ => 0.0,
            };
            // The border that goes from the side of the wider row to that of the narrower.
            let between = |wider: f64, narrower: f64| {
                let corner = End {
                    at: wider,
                    toward: inward,
                    other: side,
                };
                let meets = End::plain(narrower + inward * reach(side));
                if inward > 0.0 {
                    (corner, meets)
                } else {
                    (meets, corner)
                }
            };
            let mut from = if first || apart {
                opens
            } else {
                End::plain(top)
            };
            if let (Some(above), Some(below), false) = (above, below, apart) {
                if inside > 0.0 {
                    draw(
                        outline.bottom,
                        (lower, -1.0),
                        true,
                        between(above, below),
                        items,
                    );
                    from = End::plain(gap);
                } else if inside < 0.0 {
                    draw(
                        outline.top,
                        (upper, 1.0),
                        true,
                        between(below, above),
                        items,
                    );
                    from = opens;
                }
            }
            // The side of the upper row, where it does not go on in that of the lower.
            if let Some(above) = above.filter(|_| below.is_none() || apart || inside > 0.0) {
                let to = if last || apart || inside > 0.0 {
                    closes
                } else {
                    End::plain(gap)
                };
                draw(side, (above, inward), false, (End::plain(top), to), items);
            }
            if let Some(below) = below {
                draw(side, (below, inward), false, (from, End::plain(end)), items);
            }
        }
    }
}
