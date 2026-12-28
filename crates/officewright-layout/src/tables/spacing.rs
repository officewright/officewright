//! Tables with spacing between their cells (`w:tblCellSpacing`): each cell is a box of its
//! own that stands apart from the others and from the outline round the table.
//!
//! The gap between two cells, across and down, is twice the value written, since each of the
//! two keeps the value on its side (Rich Text Format specification 1.9.1, `\trspdl` and its
//! like for the other sides: the spacing between adjacent cells "is equal to the sum" of both).
//! The grid lines run in the middle of the gaps, and at the table's edges round all of it, the
//! gap and the outer border included ([MS-DOC] 2.9.321 and 2.9.322): the gaps come out of the
//! cells, and the columns keep their widths. So Word writes them: in two tables it saved, the
//! preferred width of a cell, which [MS-DOC] 2.9.313 has without the spacing, is twice the
//! value less than its column, and three times the value less in the first and the last column,
//! which leaves the gap between two cells at the table's edge too; and the columns of three
//! tables as wide as their page's text, in modes before Word 2013, are together as wide as the
//! text, the first cell's start margin, the last one's end margin, four times the value and
//! both outer borders.
//!
//! No page of Word's shows such a table yet, so the rest are hypotheses: that the gap above the
//! first row and below the last is that between two; that a row of an exact height holds the gap
//! above it in that height, as it does the border there ([`Prepared::heights`]), while one of a
//! least height has it besides; that a cell's text starts at its margin from the side of its box;
//! and that a page that ends between two rows keeps the gap below the last and the gap above the
//! first, header rows repeated included.

use super::{Placed, Prepared};

impl Prepared<'_, '_> {
    /// The gap between two cells, and between a cell and the outline of the table: 0 where
    /// cells share their borders.
    pub(super) fn gap(&self) -> f64 {
        2.0 * self.table.props().cell_spacing().0.max(0.0)
    }

    /// How far the box of a cell at the table's start and at its end is from the grid line
    /// there: nothing in a table whose cells share their borders.
    pub(super) fn outer_insets(&self) -> (f64, f64) {
        (self.gap(), self.gap())
    }

    /// How far the box of `placed`, a cell of row `row`, is from the grid lines of its columns,
    /// at its start and at its end: half the gap from another cell, whose box takes the other
    /// half, and all of it from the outline of the table.
    pub(super) fn insets(&self, row: usize, placed: &Placed) -> (f64, f64) {
        let half = self.gap() / 2.0;
        let outer = self.outer_insets();
        let cells = self.rows.get(row).map_or(&[][..], Vec::as_slice);
        let first = cells.first().map(|first| first.columns.start);
        let last = cells.last().map(|last| last.columns.end);
        (
            if first == Some(placed.columns.start) {
                outer.0
            } else {
                half
            },
            if last == Some(placed.columns.end) {
                outer.1
            } else {
                half
            },
        )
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
}
