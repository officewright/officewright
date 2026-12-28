//! Sections that share a page: a continuous section goes on on the page of the one before,
//! below it, in columns and between side margins of its own (design 6.2).
//!
//! A page holds a band of areas for each such section, the columns of the section side by
//! side. What [`Pager::share_page`] does follows Word's renders of `E-columns-start.docx`
//! and `-14`:
//!
//! - The columns of a section start together below the deepest column of the one above, whose
//!   space after its last paragraph is counted in the column that paragraph ends in (cases 01
//!   and 02). What the space before the section's first paragraph takes more than that is
//!   above that paragraph alone, in the first column.
//! - Its side margins hold at once (case 03), its top and bottom margins, and its headers and
//!   footers, from its next page on (cases 04 and 06).
//! - A section on a page of another size starts a new page (cases 05a and 05b).
//!
//! What does not fit below the section above goes on as from a page with text: the page or
//! column it goes to has more room.
//!
//! Footnotes of sections that share a page are in a block for each, as wide as the columns of
//! their references, under a separator of its own, one block above the other at the foot of
//! the page in the order of the sections. Word sets those of a page in one block, as
//! `E-columns-notes.docx` case 03 shows, so this is reported.
//!
//! Hypotheses until a Word render: a column break that ends a section, from a column that is
//! not the last, puts nothing in the next column; paragraphs of two sections with the same
//! borders are in one box only where both sections are in one column between the same
//! margins; a floating object that a section positions from the margins takes the side
//! margins of the section, and the top and bottom ones of its page; and beneath the text the
//! footnotes of all sections stand where the first section of the page has them.

use officewright_core::Pt;

use super::columns::column_body;
use super::{Area, AreaNotes, EPSILON, Flowed, Page, PageSink, Pager, page_box};
use crate::display::PageBox;
use crate::error::Result;
use crate::ir::SectionStart;
use crate::paragraph;

/// Where a section starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Started {
    /// On a page of its own.
    Page,
    /// Below another section on its page, in areas of its own.
    Below,
    /// Where the text before it ends.
    Here,
}

impl Page {
    /// The first area of the section that its last area is of.
    pub(super) fn band_start(&self) -> usize {
        self.areas
            .iter()
            .rposition(|area| area.column == 0)
            .unwrap_or(0)
    }

    /// How far across it its text may be, that of every section that shares it.
    pub(super) fn text_sides(&self) -> (f64, f64) {
        let areas = self.areas.iter().map(|area| area.body);
        areas.fold(
            (self.body.left.0, self.body.left.0 + self.body.width.0),
            |(left, right), body| {
                let start = body.left.0;
                (left.min(start), right.max(start + body.width.0))
            },
        )
    }

    /// The areas of each section that shares it, by their places.
    pub(super) fn bands(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let mut from = 0;
        std::iter::from_fn(move || {
            let columns = self.areas.get(from..).filter(|rest| !rest.is_empty())?;
            let count = columns
                .iter()
                .skip(1)
                .position(|area| area.column == 0)
                .map_or(columns.len(), |next| next + 1);
            let band = from..from + count;
            from = band.end;
            Some(band)
        })
    }
}

impl<'d, S: PageSink> Pager<'d, '_, '_, S> {
    /// Whether section `below` goes on on a page of section `above`: it is continuous, and its
    /// pages are of the same size.
    pub(super) fn shares_page(&self, above: usize, below: usize) -> bool {
        let section = self.document.sections().get(below);
        section.is_some_and(|section| {
            section.start() == SectionStart::Continuous
                && section.page().size() == self.setup_of(above).size()
        })
    }

    /// Whether the text of section `below`, which follows section `above`, goes on on the page
    /// in areas of its own: not where both are in one column between the same margins.
    pub(super) fn starts_below(&self, above: usize, below: usize) -> bool {
        above != below && self.shares_page(above, below) && !self.goes_on(above, below)
    }

    /// Whether sections `above` and `below` are both in one column between the same margins.
    fn goes_on(&self, above: usize, below: usize) -> bool {
        let across = |index: usize| {
            let section = self.document.sections().get(index)?;
            let count = self.columns_of(index);
            column_body((section, count), 0, (Pt(0.0), Pt(0.0))).filter(|_| count == 1)
        };
        across(above).is_some_and(|column| across(below) == Some(column))
    }

    /// Starts continuous section `index`, whose text starts at part `item` of `flow`, on the
    /// current page: in the area of the text before it where both are in one column between
    /// the same margins, else in areas of its own below it. Where a footnote goes on from the
    /// page, which takes no more text, it starts nothing here.
    pub(super) fn share_page(
        &mut self,
        flow: &[Flowed<'d>],
        item: usize,
        index: usize,
    ) -> Result<Started> {
        while self.area_notes().is_some_and(AreaNotes::closed) {
            let area = self.pages.last().and_then(|page| page.areas.last());
            match area.map(|area| area.section) {
                Some(section) if !self.in_last_column() => self.next_area(section)?,
                _ => return Ok(Started::Here),
            }
        }
        let Some((page, area, section)) = self
            .pages
            .last()
            .and_then(|page| Some((page, *page.areas.last()?)))
            .zip(self.document.sections().get(index))
            .map(|((page, area), section)| (page, area, section))
        else {
            return Ok(Started::Here);
        };
        if self.goes_on(area.section, index) {
            return Ok(Started::Here);
        }
        let first = page.band_start();
        let rooms = self.footnotes.last().and_then(|areas| areas.get(first..));
        let rooms = rooms.unwrap_or_default().iter().map(AreaNotes::room);
        let notes = rooms.fold(0.0, f64::max);
        let last = page.fragments.last().filter(|last| last.area >= first);
        // The areas of a section without text are the new section's.
        let (keep, top, under) = match last {
            None if notes == 0.0 => {
                let under = page.areas.get(first).and_then(|area| area.under);
                (first, area.body.top.0, under)
            }
            None => (page.areas.len(), area.body.top.0, None),
            Some(last) => {
                let next = flow.get(item).filter(|next| next.section == index);
                let above = flow.get(last.paragraph).and_then(Flowed::paragraph);
                let space = above.map_or(0.0, |above| {
                    let below = next.and_then(Flowed::paragraph).map(|next| next.props());
                    paragraph::own_space_after(self.document, above.props(), below).0
                });
                let bottom = (first..page.areas.len())
                    .map(|area| {
                        let end = self.end_of(page, area);
                        end + if area == last.area { space } else { 0.0 }
                    })
                    .fold(area.body.top.0, f64::max);
                (page.areas.len(), bottom, Some(last.paragraph))
            }
        };
        let down = (Pt(top), Pt(area.body.bottom.0 - notes));
        let Some(body) = column_body((section, self.columns_of(index)), 0, down) else {
            return Ok(Started::Here);
        };
        let number = page.number;
        self.report_margins(index, section.page(), number);
        if let (Some(page), Some(notes)) = (self.pages.last_mut(), self.footnotes.last_mut()) {
            page.areas.truncate(keep);
            notes.truncate(keep);
            page.areas.push(Area {
                under,
                ..Area::new(body, index, 0)
            });
            notes.push(AreaNotes::default());
        }
        self.cursor = top;
        self.above = None;
        Ok(Started::Below)
    }

    /// Where what is in area `area` of `page`, the current one, ends.
    fn end_of(&self, page: &Page, area: usize) -> f64 {
        let end = match page.areas.get(area) {
            Some(left) if area + 1 < page.areas.len() => left.end.0,
            _ => self.cursor,
        };
        page.area_fragments(area)
            .iter()
            .map(|fragment| fragment.top.0 + fragment.height.0)
            .fold(end, f64::max)
    }

    /// Whether the current area leaves its text less room than the next page would: below
    /// another section, or above its footnotes.
    pub(super) fn is_shortened(&self) -> bool {
        self.pages
            .last()
            .and_then(|page| Some((page.body, page.areas.last()?.body)))
            .is_some_and(|(page, area)| {
                area.top.0 > page.top.0 + EPSILON || area.bottom.0 < page.bottom.0 - EPSILON
            })
    }

    /// The part of the flow above the current area, one of a section below another, where the
    /// area holds no text yet: the space below it is above the area.
    pub(super) fn under(&self) -> Option<usize> {
        let area = self.pages.last()?.areas.last()?;
        area.under.filter(|_| self.area_is_empty())
    }

    /// The box of `page` for what is in its area `area`: between the side margins of the
    /// area's section, and the top and bottom ones of the section the page started in.
    pub(super) fn box_in(&self, page: &Page, area: &Area) -> PageBox {
        let own = page_box(&self.setup_of(area.section), page.number);
        let page = page_box(&self.setup_of(page.section), page.number);
        let ([left, _, right, _], [_, top, _, bottom]) = (own.margins, page.margins);
        PageBox {
            margins: [left, top, right, bottom],
            ..page
        }
        .in_column(&area.body)
    }
}

/// For each area of `page`, whose footnotes are `notes`: the room that those of the sections
/// above it on the page take, and those of the sections below it.
pub(super) fn rooms_beside(page: &Page, notes: &[AreaNotes<'_>]) -> Vec<(f64, f64)> {
    let bands: Vec<(usize, f64)> = page
        .bands()
        .map(|band| {
            let count = band.len();
            let rooms = notes.get(band).unwrap_or_default();
            let room = rooms.iter().map(AreaNotes::room).fold(0.0, f64::max);
            (count, room)
        })
        .collect();
    let mut below: f64 = bands.iter().map(|(_, room)| room).sum();
    let mut above = 0.0;
    let mut beside = Vec::with_capacity(page.areas.len());
    for (count, room) in bands {
        below -= room;
        beside.extend(std::iter::repeat_n((above, below), count));
        above += room;
    }
    beside
}
