//! Laying out a paragraph for a width: its lines, and the space above and below it.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use officewright_core::Pt;

use crate::borders::{Strokes, strokes};
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, BorderStyle, CompatFlag, CompatMode, Document, Inline, Narrower, ObjectContent,
    Paragraph, ParagraphProps, Size, TextBox, TextBoxFit,
};
use crate::itemize::{FieldValues, Item, Itemized, itemize_with, shape_runs};
use crate::lines::{Breaker, Input, Line, inline_at};
use crate::lists::{Counters, Label};
use crate::pages::report_list_formats;
use crate::report::{Location, ReportKind};
use crate::shape::Shaper;
use crate::wrap::Around;

/// The space automatic spacing (`w:beforeAutospacing`, `w:afterAutospacing`) puts
/// above or below a paragraph, whatever its font size and spacing: Word's renders of
/// `E-autospacing.docx` (11 and 20 pt text, with and without explicit spacing).
const AUTO_SPACING: Pt = Pt(14.0);

/// A paragraph laid out for a width.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParagraphLayout {
    /// The width of the column it is laid out for.
    pub(crate) width: Pt,
    /// How much less room its table cell leaves it than the cell's margins do in the grid's
    /// columns, which an object that takes all the room of its line follows
    /// (`InlineObject::placed`).
    pub(crate) narrower: Narrower,
    /// Its text and pieces, as the lines refer to them.
    pub(crate) itemized: Itemized,
    pub(crate) lines: Vec<Line>,
    /// The text boxes its objects show, laid out, in the order of their items.
    pub(crate) boxes: Vec<BoxLayout>,
}

impl ParagraphLayout {
    /// The height of the lines, with the room floating objects they go below take above
    /// them.
    pub(crate) fn height(&self) -> Pt {
        Pt(self.lines.iter().map(|line| line.advance()).sum())
    }

    /// The text box that item `item` shows, laid out.
    pub(crate) fn text_box(&self, item: usize) -> Option<&BoxLayout> {
        box_of(&self.boxes, item)
    }

    /// The size of the frame of the object that is item `item`, `written` in the document.
    pub(crate) fn frame_size(&self, item: usize, written: Size) -> Size {
        frame_size(&self.boxes, item, written)
    }
}

/// The text box that item `item` shows, of those of its paragraph.
fn box_of(boxes: &[BoxLayout], item: usize) -> Option<&BoxLayout> {
    let index = boxes.binary_search_by_key(&item, |laid| laid.item).ok()?;
    boxes.get(index)
}

/// The size of the frame of the object that is item `item` of a paragraph with these text
/// boxes, `written` in the document: as tall as its text needs for a box fitted to it
/// ([`BoxLayout::fitted`]), else as written.
pub(crate) fn frame_size(boxes: &[BoxLayout], item: usize, written: Size) -> Size {
    match box_of(boxes, item).and_then(|laid| laid.fitted) {
        Some(height) => Size::new(written.width(), height),
        None => written,
    }
}

/// The text of a text box laid out in the box's frame, inside its insets.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BoxLayout {
    /// The item of the object that shows the box.
    pub(crate) item: usize,
    /// Its paragraphs, each by its place among the box's blocks, with its layout and its
    /// top from the top of the text.
    pub(crate) paragraphs: Vec<(usize, ParagraphLayout, f64)>,
    /// The height of the text, from the space before its first paragraph to the space
    /// after its last.
    pub(crate) height: f64,
    /// The height of the frame, for a box fitted to its text (`TextBoxFit::ToText`): that
    /// of the text with the insets above and below it. None for a box as tall as written.
    pub(crate) fitted: Option<Pt>,
}

/// Lays out `paragraph` of `document` in a column `width` wide, without a list label;
/// `location` is its place, for the report. Its fields show the results the document
/// stores. For the unit tests.
#[cfg(test)]
pub(crate) fn lay_out(
    document: &Document,
    paragraph: &Paragraph,
    width: Pt,
    fonts: &mut Fonts<'_>,
    shaper: &mut Shaper,
    location: &Location,
) -> ParagraphLayout {
    lay_out_with(
        document,
        (paragraph, None),
        width,
        (fonts, shaper),
        location,
        None,
    )
}

/// Lays out `paragraph` of `document` in a column `width` wide, starting with `label` when
/// it is a list item, and the text boxes its objects show; `location` is its place, for
/// the report. Its fields show the values `fields` gives for those the layout computes,
/// else the results the document stores.
pub(crate) fn lay_out_with(
    document: &Document,
    paragraph: (&Paragraph, Option<&Label>),
    width: Pt,
    tools: (&mut Fonts<'_>, &mut Shaper),
    location: &Location,
    fields: Option<&FieldValues>,
) -> ParagraphLayout {
    lay_out_paragraph(
        document,
        paragraph,
        width,
        tools,
        (location, fields),
        (true, None, None),
    )
}

/// [`lay_out_with`], its lines going around the floating objects of `around`.
pub(crate) fn lay_out_around(
    document: &Document,
    paragraph: (&Paragraph, Option<&Label>),
    width: Pt,
    tools: (&mut Fonts<'_>, &mut Shaper),
    (location, fields): (&Location, Option<&FieldValues>),
    around: &Around<'_>,
) -> ParagraphLayout {
    lay_out_paragraph(
        document,
        paragraph,
        width,
        tools,
        (location, fields),
        (true, None, Some(around)),
    )
}

/// [`lay_out_with`] for a paragraph in a table cell, where a tab to a stop past the end of
/// its line does otherwise than in the body before mode 15 (`Breaker::past_end`). The cell's
/// content is `width` wide, `narrower` less than its margins leave it in the grid's columns.
pub(crate) fn lay_out_in_cell(
    document: &Document,
    paragraph: (&Paragraph, Option<&Label>),
    (width, narrower): (Pt, Narrower),
    tools: (&mut Fonts<'_>, &mut Shaper),
    location: &Location,
    fields: Option<&FieldValues>,
) -> ParagraphLayout {
    lay_out_paragraph(
        document,
        paragraph,
        width,
        tools,
        (location, fields),
        (true, Some(narrower), None),
    )
}

/// [`lay_out_with`], laying out the text boxes of the paragraph's objects when `boxes`
/// holds, as it does but in a text box: no box is laid out in a box, which
/// `Document::validate` refuses, so that a document that was not validated cannot make the
/// layout recurse without bound. `cell` says the paragraph is in a table cell, and how much
/// less room that leaves it than its margins do in the grid's columns; `around`, what
/// floating objects its lines go around.
fn lay_out_paragraph(
    document: &Document,
    (paragraph, label): (&Paragraph, Option<&Label>),
    width: Pt,
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    (location, fields): (&Location, Option<&FieldValues>),
    (boxes, cell, around): (bool, Option<Narrower>, Option<&Around<'_>>),
) -> ParagraphLayout {
    let itemized = itemize_with(
        document,
        (label, paragraph.inlines()),
        (fonts, shaper),
        location,
        fields,
    );
    let shaped = shape_runs(document, &itemized, fonts, shaper, location);
    // Before the lines, which are as tall as the frames of the boxes in them.
    let laid = if boxes {
        lay_out_boxes(
            document,
            paragraph,
            &itemized,
            (fonts, shaper),
            (location, fields),
        )
    } else {
        Vec::new()
    };
    let input = Input {
        document,
        paragraph,
        width,
        location,
        cell,
        around,
        boxes: &laid,
        // Only a text box's paragraphs are laid out without their boxes.
        in_box: !boxes,
    };
    let lines = Breaker::new(input, &itemized, &shaped, fonts, shaper).lines();
    // Word hyphenates only where a line wraps, in a paragraph that does not suppress it, in a
    // document that asks for it (Part 1 §17.3.1.34, §17.15.1.10), so the entry names the
    // first paragraph with such a line: a document whose paragraphs all suppress it, or
    // whose lines all end otherwise, gets none.
    if document.settings().hyphenation().auto()
        && !paragraph.props().suppress_auto_hyphens()
        && lines.iter().any(Line::wraps)
    {
        fonts.report_once(
            ReportKind::FeatureUnsupported,
            location,
            "automatic hyphenation is not done: words are not hyphenated at the ends of lines"
                .to_owned(),
        );
    }
    ParagraphLayout {
        width,
        narrower: cell.unwrap_or_default(),
        itemized,
        lines,
        boxes: laid,
    }
}

/// The text boxes that the objects of `paragraph`, itemized as `itemized`, show, laid out.
fn lay_out_boxes(
    document: &Document,
    paragraph: &Paragraph,
    itemized: &Itemized,
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    (location, fields): (&Location, Option<&FieldValues>),
) -> Vec<BoxLayout> {
    let mut boxes = Vec::new();
    for (item, entry) in itemized.items.iter().enumerate() {
        let (Item::Object(path) | Item::Anchored(path)) = entry else {
            continue;
        };
        if let Some((text_box, size)) = inline_at(paragraph.inlines(), path).and_then(text_box) {
            let laid = lay_out_box(
                document,
                (item, text_box, size),
                (fonts, shaper),
                (location, fields),
            );
            boxes.push(laid);
        }
    }
    boxes
}

/// The text box `inline` shows, if it is an object that shows one, with the size of the
/// object's frame.
pub(crate) fn text_box(inline: &Inline) -> Option<(&TextBox, Size)> {
    let (content, size) = match inline {
        Inline::Object(object) => (object.content(), object.size()),
        Inline::Anchored(object) => (object.content(), object.size()),
        _ => return None,
    };
    match content {
        ObjectContent::TextBox(text_box) => Some((text_box, size)),
        _ => None,
    }
}

/// `text_box` laid out in a frame of `size`, inside its insets, as a story of its own: its
/// paragraphs stacked with their spacing as in a header (a hypothesis, until Word renders
/// `E-textbox-*.docx`), their list labels counted from the box's start. Tables in the box,
/// and floating objects in its paragraphs, are left out and reported. `item` is that of the
/// object that shows it.
fn lay_out_box(
    document: &Document,
    (item, text_box, size): (usize, &TextBox, Size),
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    (location, fields): (&Location, Option<&FieldValues>),
) -> BoxLayout {
    let insets = text_box.insets();
    let width = Pt((size.width().0 - insets.left().0 - insets.right().0).max(0.0));
    let mut counters = Counters::default();
    let mut paragraphs = Vec::new();
    let mut height = 0.0;
    let mut above: Option<&Paragraph> = None;
    let holds_table = text_box
        .blocks()
        .iter()
        .any(|block| matches!(block, Block::Table(_)));
    if holds_table {
        fonts.report_once(
            ReportKind::FeatureUnsupported,
            location,
            "tables in text boxes are not drawn yet".to_owned(),
        );
    }
    for (index, block) in text_box.blocks().iter().enumerate() {
        let Block::Paragraph(inner) = block else {
            continue;
        };
        height += match above {
            Some(above) => space_between(document, above.props(), inner.props()).0,
            None => space_before(document, inner.props()).0,
        };
        let label = inner
            .list()
            .and_then(|item| counters.label(document, &item, location));
        let layout = lay_out_paragraph(
            document,
            (inner, label.as_ref()),
            width,
            (fonts, shaper),
            (location, fields),
            (false, None, None),
        );
        if layout
            .itemized
            .items
            .iter()
            .any(|item| matches!(item, Item::Anchored(_)))
        {
            fonts.report_once(
                ReportKind::FeatureUnsupported,
                location,
                "floating objects in text boxes are not drawn".to_owned(),
            );
        }
        // Its borders' room, as in the body (#597).
        let (room_above, room_below) = box_borders(
            box_neighbour(text_box, index.checked_sub(1)),
            inner.props(),
            box_neighbour(text_box, index.checked_add(1)),
        )
        .rooms();
        height += room_above;
        let top = height;
        height += layout.height().0 + room_below;
        paragraphs.push((index, layout, top));
        above = Some(inner);
    }
    if let Some(last) = above {
        height += space_after(document, last.props()).0;
    }
    report_list_formats(&counters, fonts);
    // The height of a table is not known, since boxes draw none.
    let fits = text_box.fit() == TextBoxFit::ToText && !holds_table && !paragraphs.is_empty();
    let fitted = fits.then(|| Pt((insets.top().0 + height + insets.bottom().0).max(0.0)));
    BoxLayout {
        item,
        paragraphs,
        height,
        fitted,
    }
}

/// The properties of the block at `index` of `text_box`, where it is a paragraph: a
/// neighbour whose borders may share a box with those of a paragraph next to it.
pub(crate) fn box_neighbour(text_box: &TextBox, index: Option<usize>) -> Option<&ParagraphProps> {
    match text_box.blocks().get(index?) {
        Some(Block::Paragraph(paragraph)) => Some(paragraph.props()),
        _ => None,
    }
}

/// The width the paragraphs of a table cell are measured in for their widest line: wider
/// than any table (a PDF places nothing farther than 32,767 pt from a page's corner), so
/// that only their breaks end lines.
const MEASURE_WIDTH: Pt = Pt(1.0e6);

/// The narrowest width `paragraph` of `document` fits in with no word broken between its
/// characters, and the width it takes with no line wrapped, its indents included, starting
/// with `label` when it is a list item: what a table that fits its columns to their
/// content measures each cell's paragraphs by (design 8.2), in a cell whose borders leave
/// its text `narrower` less room than its margins do. `location` is its place, for the
/// report; its fields show the values `fields` gives, as when it is laid out.
pub(crate) fn content_widths(
    document: &Document,
    (paragraph, label): (&Paragraph, Option<&Label>),
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    location: &Location,
    (fields, narrower): (Option<&FieldValues>, Narrower),
) -> (Pt, Pt) {
    let itemized = itemize_with(
        document,
        (label, paragraph.inlines()),
        (fonts, shaper),
        location,
        fields,
    );
    let shaped = shape_runs(document, &itemized, fonts, shaper, location);
    let input = Input {
        document,
        paragraph,
        width: MEASURE_WIDTH,
        location,
        // Widths only: no line's height is read.
        cell: Some(narrower),
        around: None,
        boxes: &[],
        in_box: false,
    };
    let mut breaker = Breaker::new(input, &itemized, &shaped, fonts, shaper);
    let min = breaker.min_width();
    let max = breaker.max_width(min);
    (min, Pt(max.0.max(min.0)))
}

/// The space between a paragraph with `above` and the one with `below` that follows it,
/// in `document`: the larger of the space below the first and the space above the
/// second, as Word's renders of `cv-en-academic-open.docx` and `cv-en-classic-open.docx`
/// show (12 pt below and 12 pt above make 12 pt; 6 and 14 make 14; 4 and 6 make 6).
///
/// Contextual spacing leaves out a paragraph's own space next to a paragraph of the
/// same style (ECMA-376 Part 1, §17.3.1.9). Automatic spacing is 14 pt
/// (`E-autospacing.docx`), and the legacy option `doNotUseHTMLParagraphAutoSpacing`
/// turns it off, so that the explicit values apply (`E-autospacing-nohtml.docx`). Word puts
/// no automatic space between two items of a list (`E-autospacing-first.docx`, cases 24 and
/// 25), where the layout does not follow it yet.
pub(crate) fn space_between(
    document: &Document,
    above: &ParagraphProps,
    below: &ParagraphProps,
) -> Pt {
    let after = own_space_after(document, above, Some(below));
    let before = own_space_before(document, below, Some(above));
    Pt(after.0.max(before.0))
}

/// The space a paragraph with `props` keeps below it before the paragraph `below` it:
/// none when contextual spacing leaves it out next to a paragraph of the same style.
pub(crate) fn own_space_after(
    document: &Document,
    props: &ParagraphProps,
    below: Option<&ParagraphProps>,
) -> Pt {
    if props.contextual_spacing()
        && below.is_some_and(|below| below.style_key() == props.style_key())
    {
        Pt(0.0)
    } else {
        space_after(document, props)
    }
}

/// The space a paragraph with `props` keeps above it after the paragraph `above` it:
/// none when contextual spacing leaves it out next to a paragraph of the same style.
pub(crate) fn own_space_before(
    document: &Document,
    props: &ParagraphProps,
    above: Option<&ParagraphProps>,
) -> Pt {
    if props.contextual_spacing()
        && above.is_some_and(|above| above.style_key() == props.style_key())
    {
        Pt(0.0)
    } else {
        space_before(document, props)
    }
}

/// The space above a paragraph with `props`, with no paragraph above it to share it.
pub(crate) fn space_before(document: &Document, props: &ParagraphProps) -> Pt {
    let spacing = props.spacing();
    if auto_spacing(document) && spacing.before_auto() {
        AUTO_SPACING
    } else {
        spacing.before()
    }
}

/// The space above the first paragraph of the document or of a table cell, with `props`:
/// its own, but no automatic space. Word's renders, all of paragraphs with 5 pt before and
/// automatic spacing:
///
/// - `business/letter-cfo-controller-alert` (mode 14) starts the document's first line at
///   the top margin (#833).
/// - `business/form-ec-state-aid-notification-de`, `-el` and `-bg` (mode 14) start the first
///   line of 17 cells right below the row's top border: its box ends 13.4 to 14.3 pt below
///   the border, one line's height (#879).
/// - `business/contract-hhs-sow-usability-testing`, `business/report-hhs-usability-test-plan`
///   and `-report` (mode 12) centre the text of a footer's cells level with that of the cell
///   beside them without the space.
/// - `E-autospacing-first` and `E-autospacing-first-14` (modes 15 and 14) do so for the
///   document's first line (case 01) and for a cell's (cases 12, 16 and 18).
///
/// They also show none above the first paragraph of a text box (case 20) and of a header
/// (case 27), where the layout does not follow Word yet. Hypotheses: the same in mode 11;
/// that where the document turns automatic spacing off, the explicit space stands there as
/// between paragraphs; and that automatic space stays above a cell's first paragraph after a
/// nested table.
pub(crate) fn first_space_before(document: &Document, props: &ParagraphProps) -> Pt {
    if auto_spacing(document) && props.spacing().before_auto() {
        Pt(0.0)
    } else {
        space_before(document, props)
    }
}

/// The space above a paragraph with `props` that starts a page by its section or by a page
/// break before it, `above` the paragraph before it on the page before, if that is one. Word
/// 2013 and later keep all of it (`E-space-before-top`, case 5). Before, Word lays the space
/// between the two out as on one page, and the part of it that is the space below `above`
/// stays on the page before: 24 pt after none stay (`E-space-before-top-11`, `-12` and `-14`,
/// cases 3, 5, 9 and 10), 12 after 12 and 6 after 6 leave none (`E-wrap-parts-tab-12` case 3,
/// `contract-ec-data-processing-clauses-bg`, `-de` and `-el`; #804). Two spaces that differ and
/// are both more than nothing, and contextual spacing, are hypotheses until a Word render.
pub(crate) fn space_at_page_start(
    document: &Document,
    above: Option<&ParagraphProps>,
    props: &ParagraphProps,
) -> Pt {
    match above {
        Some(above) if document.settings().compat_mode() < CompatMode::Word2013 => {
            Pt(space_between(document, above, props).0
                - own_space_after(document, above, Some(props)).0)
        }
        _ => space_before(document, props),
    }
}

/// The space below a paragraph with `props`, with no paragraph below it to share it.
pub(crate) fn space_after(document: &Document, props: &ParagraphProps) -> Pt {
    let spacing = props.spacing();
    if auto_spacing(document) && spacing.after_auto() {
        AUTO_SPACING
    } else {
        spacing.after()
    }
}

/// The space below the last paragraph of a table cell, with `props`: its own, but no automatic
/// space, as above the first ([`first_space_before`]). In Word's renders of
/// `E-autospacing-first` and `E-autospacing-first-14` (modes 15 and 14) the row ends right
/// below its line (cases 14, 16 and 18). Hypotheses: the same in modes 11 and 12, and that the
/// explicit space stands there where the document turns automatic spacing off.
pub(crate) fn last_space_after(document: &Document, props: &ParagraphProps) -> Pt {
    if auto_spacing(document) && props.spacing().after_auto() {
        Pt(0.0)
    } else {
        space_after(document, props)
    }
}

/// Word's grid for the measures of a paragraph's borders: 1/600 in.
const BORDER_GRID: f64 = 0.12;

/// A width or a space of a paragraph's border as Word lays it out: rounded down to its grid
/// of 1/600 in. Word's PDFs of `E-cut-lines-text` and `E-para-shading-borders-sides` draw a
/// border of 0.5 pt 0.48 pt wide, of 0.75 pt 0.72, of 1.5 pt 1.44, and keep a space of 1 pt
/// as 0.96 pt and of 4 pt as 3.96 (#597).
pub(crate) fn border_measure(points: f64) -> f64 {
    ((points / BORDER_GRID) + 1e-9).floor().max(0.0) * BORDER_GRID
}

/// Whether paragraphs with `above` and `below`, one under the other, share one box of
/// borders: with the same borders and the same indents, Word draws the top border above
/// the first and the bottom border below the last only, and the border between them
/// (`w:between`) in between.
pub(crate) fn same_border_box(above: &ParagraphProps, below: &ParagraphProps) -> bool {
    above.borders() == below.borders() && above.indent() == below.indent()
}

/// The room a paragraph with `props` keeps above its first line for its top border, after
/// the paragraph `above` it: the border's width and its space, as Word lays them out
/// ([`border_measure`]); none where it shares its box with the paragraph above.
pub(crate) fn border_room_above(props: &ParagraphProps, above: Option<&ParagraphProps>) -> f64 {
    if above.is_some_and(|above| same_border_box(above, props)) {
        return 0.0;
    }
    props.borders().top().map_or(0.0, border_room)
}

/// The room a paragraph with `props` keeps below its last line for its bottom border,
/// before the paragraph `below` it: the border between it and `below` where the two share a
/// box, else its bottom border.
pub(crate) fn border_room_below(props: &ParagraphProps, below: Option<&ParagraphProps>) -> f64 {
    let borders = props.borders();
    let border = if below.is_some_and(|below| same_border_box(props, below)) {
        borders.between()
    } else {
        borders.bottom()
    };
    border.map_or(0.0, border_room)
}

/// The borders a paragraph draws above and below its lines, and whether the paragraphs above
/// and below it share its box.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BoxBorders {
    pub(crate) top: Option<Border>,
    /// The bottom border of the box, or the border between this paragraph and the next one in
    /// it where `shares_below`.
    pub(crate) bottom: Option<Border>,
    pub(crate) shares_above: bool,
    pub(crate) shares_below: bool,
    /// Whether the page, or the column, ends below this paragraph, so that the next one in its
    /// box is on another.
    pub(crate) ends_page: bool,
}

impl BoxBorders {
    /// The room the top and the bottom border take.
    pub(crate) fn rooms(&self) -> (f64, f64) {
        let room = |border: Option<Border>| border.map_or(0.0, border_room);
        (room(self.top), room(self.bottom))
    }
}

/// The borders a paragraph with `props` draws in a story where the paragraph `above` it
/// and the paragraph `below` it are its neighbours, as in the body (`Pager::place`,
/// `Pager::put`): its top border unless the paragraph above shares its box, its bottom
/// border or the border between it and the next paragraph of its box, and whether the
/// paragraph above shares its box, whose side borders then reach up to it (#597).
pub(crate) fn box_borders(
    above: Option<&ParagraphProps>,
    props: &ParagraphProps,
    below: Option<&ParagraphProps>,
) -> BoxBorders {
    let borders = props.borders();
    let shares_above = above.is_some_and(|above| same_border_box(above, props));
    let shares_below = below.is_some_and(|below| same_border_box(props, below));
    BoxBorders {
        top: borders.top().filter(|_| !shares_above),
        bottom: if shares_below {
            borders.between()
        } else {
            borders.bottom()
        },
        shares_above,
        shares_below,
        ends_page: false,
    }
}

/// The room `border` takes across its line: its lines and the gaps between them
/// ([`border_lines`]), and its space.
pub(crate) fn border_room(border: Border) -> f64 {
    border_lines(&border) + border_measure(border.space().0)
}

/// The lines a paragraph's `border` is drawn as, as Word lays them out ([`border_measure`]).
/// Those of a double border are as wide as the border, and so is the gap between them (Word
/// draws a double 0.5 pt border as 0.48, 0.51 and 0.48 pt); dashed, dotted and the other
/// styles of one line take one width (`E-cut-lines-text`, cases 04 to 06). That the borders of
/// three lines and those of a thin and a wide line are drawn on a paragraph as in a table
/// ([`strokes`]) is a hypothesis until a Word render (#1029).
pub(crate) fn border_strokes(border: &Border) -> Strokes {
    strokes(border, border_measure)
}

/// How far a paragraph's `border` reaches across: its lines and the gaps between them. That a
/// border whose lines are not known takes three of its widths where it has two lines and five
/// where it has three is a hypothesis until a Word render.
fn border_lines(border: &Border) -> f64 {
    match border.style() {
        BorderStyle::ThinThickMediumGap
        | BorderStyle::ThickThinMediumGap
        | BorderStyle::ThinThickLargeGap
        | BorderStyle::ThickThinLargeGap
        | BorderStyle::DoubleWave => border_measure(border.width().0) * 3.0,
        BorderStyle::ThinThickThinMediumGap | BorderStyle::ThinThickThinLargeGap => {
            border_measure(border.width().0) * 5.0
        }
        _ => border_strokes(border).room(),
    }
}

/// Whether automatic spacing is on in `document`.
fn auto_spacing(document: &Document) -> bool {
    !document
        .settings()
        .has_compat_flag(&CompatFlag::DoNotUseHTMLParagraphAutoSpacing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{DocumentSettings, Spacing, StyleKey};

    fn spaced(before: f64, after: f64, before_auto: bool, after_auto: bool) -> ParagraphProps {
        ParagraphProps::default().with_spacing(
            Spacing::default()
                .with_before(Pt(before))
                .with_after(Pt(after))
                .with_before_auto(before_auto)
                .with_after_auto(after_auto),
        )
    }

    /// The space between paragraphs `a` and `b`.
    fn between(document: &Document, a: &ParagraphProps, b: &ParagraphProps) -> f64 {
        space_between(document, a, b).0
    }

    #[test]
    fn border_measures_are_rounded_down_to_word_s_grid() {
        // Review of #673: Word lays a border's width and space out on its grid of 1/600 in,
        // rounded down: 0.5 pt is 0.48, 0.75 is 0.72, 1.5 is 1.44, a space of 1 pt is 0.96
        // and of 4 pt 3.96 (`E-cut-lines-text`, `E-para-shading-borders-sides`).
        for (points, laid) in [
            (0.5, 0.48),
            (0.75, 0.72),
            (1.5, 1.44),
            (1.0, 0.96),
            (4.0, 3.96),
        ] {
            assert!((border_measure(points) - laid).abs() < 1e-9, "{points}");
        }
    }

    #[test]
    fn no_paragraph_gives_harfrust_a_run_of_a_face_refused_before() {
        use crate::ir::{RunFonts, RunStyle};
        use crate::shape::HARFRUST_CALLS;
        // Issue #405: once a run of a face is refused, the layout's later paragraphs in
        // it go to HarfRust neither to be shaped nor to be cut where a cluster starts: a
        // run longer than the itemizer cuts runs at (4,096 bytes) is not shaped either.
        let font = crate::testing::with_multiplied_a(crate::testing::minimal(), 64);
        let book = crate::testing::book(vec![font]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let mut lay_out_text = |text: &str| {
            let paragraph = Paragraph::new(style).with_inlines([Inline::text(text, style)]);
            let before = HARFRUST_CALLS.with(std::cell::Cell::get);
            lay_out(
                &document,
                &paragraph,
                Pt(400.0),
                &mut fonts,
                &mut shaper,
                &location,
            );
            HARFRUST_CALLS.with(std::cell::Cell::get) - before
        };
        let long = " ".repeat(5000);
        assert!(lay_out_text("A") > 0);
        assert_eq!(lay_out_text(&long), 0);
    }

    #[test]
    fn text_the_itemizer_cuts_for_its_length_counts_toward_the_layout_s_work() {
        use crate::ir::{RunFonts, RunStyle};
        use crate::report::ReportKind;
        // Issue #405: a paragraph longer than the itemizer cuts runs at (4,096 bytes) in a
        // face whose `A` makes two glyphs of thousands of lookups: HarfRust finds where its
        // clusters start, and that work takes the layout past its allowance, so the next
        // paragraph's text, in another face, is drawn nominally, and that is reported.
        let many = crate::testing::renamed(
            crate::testing::with_multiplied_a_and_unused_lookups(
                crate::testing::minimal(),
                2,
                16_383,
            ),
            "Officewright Many",
        );
        let book = crate::testing::book(vec![many, crate::testing::minimal()]);
        let mut document = Document::default();
        let mut style = |family: &str| {
            document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new(family))
                    .with_size(Pt(10.0)),
            )
        };
        let (many, plain) = (style("Officewright Many"), style("Officewright Test"));
        let location = Location::default();
        // The long paragraph laid out, then measured as a table measures its cells'.
        for measured in [false, true] {
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let long = Paragraph::new(many).with_inlines([Inline::text("A".repeat(4_100), many)]);
            if measured {
                content_widths(
                    &document,
                    (&long, None),
                    (&mut fonts, &mut shaper),
                    &location,
                    (None, Narrower::default()),
                );
            } else {
                lay_out(
                    &document,
                    &long,
                    Pt(400.0),
                    &mut fonts,
                    &mut shaper,
                    &location,
                );
            }
            let short = Paragraph::new(plain).with_inlines([Inline::text("A", plain)]);
            lay_out(
                &document,
                &short,
                Pt(400.0),
                &mut fonts,
                &mut shaper,
                &location,
            );
            let report = fonts.into_report();
            let messages: Vec<&str> = report
                .entries()
                .iter()
                .filter(|entry| entry.kind() == ReportKind::FeatureUnsupported)
                .map(|entry| entry.message())
                .collect();
            assert!(
                messages.iter().any(|message| message.starts_with(
                    "shaping the document's text has taken more work than the layout allows \
                     for its length; the text in \"Officewright Test\""
                )),
                "measured {measured}: {messages:?}"
            );
        }
    }

    #[test]
    fn a_text_box_s_paragraph_takes_no_stop_past_the_end_before_mode_15() {
        use crate::ir::{CompatMode, Inline, RunFonts, RunStyle, TabStop};
        use crate::testing::{book, minimal};
        // In mode 14 the text after a tab to the paragraph's own stop past the end goes to
        // the stop in the body, and wraps in a text box (`Breaker::past_end`): a box's
        // paragraphs are those laid out without their boxes.
        let book = book(vec![minimal()]);
        let mut document =
            Document::new(DocumentSettings::default().with_compat_mode(CompatMode::Word2010));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style)
            .with_props(
                ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(50.0))]),
            )
            .with_inlines([
                Inline::text("A", style),
                Inline::tab(style),
                Inline::text("A", style),
            ]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        for (boxes, lines) in [(true, 1), (false, 2)] {
            let layout = lay_out_paragraph(
                &document,
                (&paragraph, None),
                Pt(30.0),
                (&mut fonts, &mut shaper),
                (&location, None),
                (boxes, None, None),
            );
            assert_eq!(layout.lines.len(), lines, "boxes {boxes}");
        }
    }

    #[test]
    fn the_space_between_two_paragraphs_is_the_larger_of_theirs() {
        // Word's renders of the CVs: 12 pt below and 12 pt above are 12.08 pt apart
        // (cv-en-academic-open), 6 and 14 are 14.05, 4 and 6 are 6.09, 2 and 6 are 5.89
        // (cv-en-classic-open).
        let document = Document::default();
        for (after, before, gap) in [
            (12.0, 12.0, 12.0),
            (6.0, 14.0, 14.0),
            (4.0, 6.0, 6.0),
            (2.0, 6.0, 6.0),
        ] {
            let a = spaced(0.0, after, false, false);
            let b = spaced(before, 0.0, false, false);
            assert_eq!(between(&document, &a, &b), gap);
        }
        // With nothing to share them, a paragraph's own spaces.
        let own = spaced(6.0, 10.0, false, false);
        assert_eq!(space_before(&document, &own), Pt(6.0));
        assert_eq!(space_after(&document, &own), Pt(10.0));
    }

    #[test]
    fn automatic_spacing_is_14_points_and_one_between_two() {
        // E-autospacing: shaded 20 pt lines 33.96 pt apart around an automatic
        // paragraph, 14 pt between two automatic ones, explicit values ignored.
        let document = Document::default();
        let plain = spaced(0.0, 0.0, false, false);
        let auto = spaced(0.0, 0.0, true, true);
        assert_eq!(between(&document, &plain, &auto), 14.0);
        assert_eq!(between(&document, &auto, &plain), 14.0);
        assert_eq!(between(&document, &auto, &auto), 14.0);
        let explicit = spaced(24.0, 24.0, true, true);
        assert_eq!(between(&document, &plain, &explicit), 14.0);
        assert_eq!(between(&document, &explicit, &plain), 14.0);
        let before_only = spaced(0.0, 0.0, true, false);
        assert_eq!(between(&document, &before_only, &plain), 0.0);
        assert_eq!(space_before(&document, &auto), Pt(14.0));
    }

    #[test]
    fn the_legacy_option_turns_automatic_spacing_off() {
        // E-autospacing-nohtml: the explicit values apply, 0 when there are none.
        let settings = DocumentSettings::default()
            .with_compat_flags([CompatFlag::DoNotUseHTMLParagraphAutoSpacing]);
        let document = Document::new(settings);
        let plain = spaced(0.0, 0.0, false, false);
        let auto = spaced(0.0, 0.0, true, true);
        assert_eq!(between(&document, &plain, &auto), 0.0);
        assert_eq!(between(&document, &auto, &auto), 0.0);
        let explicit = spaced(24.0, 24.0, true, true);
        assert_eq!(between(&document, &plain, &explicit), 24.0);
        assert_eq!(between(&document, &explicit, &plain), 24.0);
    }

    #[test]
    fn contextual_spacing_leaves_out_the_space_next_to_the_same_style() {
        let document = Document::default();
        let style = |key, contextual| {
            spaced(6.0, 10.0, false, false)
                .with_style_key(StyleKey::new(key))
                .with_contextual_spacing(contextual)
        };
        // Both sides ask for it: no space at all.
        assert_eq!(between(&document, &style(1, true), &style(1, true)), 0.0);
        // Only the second: its space above goes, the first's below stays.
        assert_eq!(between(&document, &style(1, false), &style(1, true)), 10.0);
        // Only the first: its space below goes.
        assert_eq!(between(&document, &style(1, true), &style(1, false)), 6.0);
        // Different styles: both stay, and the larger counts, whichever side it is on.
        assert_eq!(between(&document, &style(1, true), &style(2, true)), 10.0);
        let before_larger =
            |key| style(key, true).with_spacing(Spacing::default().with_before(Pt(12.0)));
        assert_eq!(between(&document, &style(1, true), &before_larger(2)), 12.0);
        assert_eq!(between(&document, &style(1, true), &before_larger(1)), 0.0);
    }

    #[test]
    fn a_large_mark_makes_a_line_of_text_no_taller_in_a_table_cell_either() {
        for mode in [CompatMode::Word2007, CompatMode::Word2013] {
            check_a_large_mark(mode);
        }
    }

    fn check_a_large_mark(mode: CompatMode) {
        use crate::fonts::Fonts;
        use crate::ir::{
            AnchoredObject, BreakClear, DocumentSettings, Field, FieldKind, HorizontalAnchor,
            ImageData, ImageFormat, Inline, InlineObject, ObjectContent, Picture, RunFonts,
            RunStyle, Size, VerticalAnchor,
        };
        use crate::testing::{book, minimal};
        // The test font: a line of 1.15 em. 10 pt text with a 20 pt mark and a 20 pt
        // break: in a cell as out of one, each line of text is as tall as its text, as in
        // Word's references of E-cell-mark-height and -14.
        let book = book(vec![minimal()]);
        let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
        let style = |size: f64| {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(size))
        };
        let (small, big) = (
            document.add_run_style(style(10.0)),
            document.add_run_style(style(20.0)),
        );
        let text = Paragraph::new(big).with_inlines([
            Inline::text("A", small),
            Inline::line_break(BreakClear::None, big),
            Inline::text("A", small),
        ]);
        // A line of an inline picture is as tall as the picture, and in mode 15 no lower than
        // an empty line in the 10 pt font of its run, 11.5 pt, in a cell as out of one: Word's
        // renders of E-object-line-height, and of E-cell-mark-height-picture, whose 20 pt
        // marks add nothing to pictures of 20 pt in runs of 11 pt (#729). The font's ascent is
        // 9 pt. In older modes it is no lower than the empty line of the mark, 23 pt, or on a
        // line a break ends of the break (E-line-multiple-mixed-14, cases 5 and 6; for cells,
        // and for mode 12, a hypothesis).
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let object = |height: f64| {
            InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(40.0), Pt(height)),
            )
        };
        let inline = |height: f64| Inline::Object(object(height).with_style(Some(small)));
        let picture = |height: f64| Paragraph::new(big).with_inlines([inline(height)]);
        // A picture without a style takes the mark's: an empty line is 23 pt.
        let unnamed =
            |height: f64| Paragraph::new(big).with_inlines([Inline::Object(object(height))]);
        // The taller of two pictures in runs of 10 and 20 pt, and of the runs' empty lines.
        let two = |first: f64, second: f64| {
            let second = Inline::Object(object(second).with_style(Some(big)));
            Paragraph::new(big).with_inlines([inline(first), second])
        };
        let turned = |first: f64, second: f64| {
            let first = Inline::Object(object(first).with_style(Some(big)));
            Paragraph::new(big).with_inlines([first, inline(second)])
        };
        // A picture in the result of a field takes the empty line of its run too.
        let in_field = |height: f64| {
            let field = Field::new(FieldKind::Other("INCLUDEPICTURE".into()), big)
                .with_result([inline(height)]);
            Paragraph::new(big).with_inlines([Inline::Field(field)])
        };
        // Beside text a low picture's run gives the line its empty line in mode 15 (family
        // 3 of the Word sweep), and nothing in older modes (a hypothesis).
        let low_beside = |height: f64| {
            let low = Inline::Object(object(height).with_style(Some(big)));
            Paragraph::new(big).with_inlines([Inline::text("A", small), low])
        };
        // A 20 pt break ending the picture's line adds nothing to it in mode 15 (a hypothesis).
        let broken = |height: f64| {
            Paragraph::new(big).with_inlines([
                inline(height),
                Inline::line_break(BreakClear::None, big),
                Inline::text("A", small),
            ])
        };
        // A line of 10 pt text beside that picture is as tall in a cell as out of one: the
        // 20 pt mark adds nothing to it (a hypothesis for cells).
        let beside = Paragraph::new(big).with_inlines([Inline::text("A", small), inline(30.0)]);
        // A line holding only the anchor of a floating picture, which takes no room in it,
        // has the mark's height.
        let anchored = Paragraph::new(big).with_inlines([Inline::anchored(AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(40.0), Pt(30.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        ))]);
        let heights = |paragraph: &Paragraph, cell: bool| -> Vec<f64> {
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let tools = (&mut fonts, &mut shaper);
            let location = Location::default();
            let layout = if cell {
                lay_out_in_cell(
                    &document,
                    (paragraph, None),
                    (Pt(200.0), Narrower::default()),
                    tools,
                    &location,
                    None,
                )
            } else {
                lay_out_with(
                    &document,
                    (paragraph, None),
                    Pt(200.0),
                    tools,
                    &location,
                    None,
                )
            };
            layout.lines.iter().map(|line| line.height.0).collect()
        };
        let line = |size: f64| size * 1.15;
        let close = |a: &[f64], b: &[f64]| {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
        };
        assert!(
            close(&heights(&text, false), &[line(10.0), line(10.0)]),
            "{:?}",
            heights(&text, false)
        );
        assert!(
            close(&heights(&text, true), &[line(10.0), line(10.0)]),
            "{:?}",
            heights(&text, true)
        );
        for cell in [false, true] {
            for (paragraph, in_15, older) in [
                (picture(5.0), vec![11.5], vec![23.0]),
                (picture(9.0), vec![11.5], vec![23.0]),
                (picture(9.5), vec![11.5], vec![23.0]),
                (picture(11.25), vec![11.5], vec![23.0]),
                (picture(12.0), vec![12.0], vec![23.0]),
                (picture(20.0), vec![20.0], vec![23.0]),
                (picture(30.0), vec![30.0], vec![30.0]),
                (unnamed(5.0), vec![23.0], vec![23.0]),
                (unnamed(20.0), vec![23.0], vec![23.0]),
                (unnamed(24.0), vec![24.0], vec![24.0]),
                (two(12.0, 5.0), vec![23.0], vec![23.0]),
                (two(20.0, 19.0), vec![23.0], vec![23.0]),
                (two(24.0, 5.0), vec![24.0], vec![24.0]),
                (turned(5.0, 12.0), vec![23.0], vec![23.0]),
                (turned(19.0, 20.0), vec![23.0], vec![23.0]),
                (in_field(5.0), vec![11.5], vec![23.0]),
                (in_field(20.0), vec![20.0], vec![23.0]),
                (low_beside(5.0), vec![23.0], vec![11.5]),
                (broken(5.0), vec![11.5, 11.5], vec![23.0, 11.5]),
                (broken(20.0), vec![20.0, 11.5], vec![23.0, 11.5]),
            ] {
                let expected = if mode == CompatMode::Word2013 {
                    in_15
                } else {
                    older
                };
                let found = heights(&paragraph, cell);
                assert!(
                    close(&found, &expected),
                    "{mode:?}, cell {cell}: {found:?}, not {expected:?}, of {:?}",
                    paragraph.inlines()
                );
            }
        }
        let out_of_cell = heights(&beside, false);
        assert!(
            out_of_cell.len() == 1 && close(&heights(&beside, true), &out_of_cell),
            "{out_of_cell:?}, {:?}",
            heights(&beside, true)
        );
        for cell in [false, true] {
            assert!(
                close(&heights(&anchored, cell), &[line(20.0)]),
                "cell {cell}: {:?}",
                heights(&anchored, cell)
            );
        }
    }

    #[test]
    fn a_list_label_beside_a_picture_adds_no_mark_in_a_table_cell() {
        use crate::fonts::Fonts;
        use crate::ir::{
            ImageData, ImageFormat, Inline, InlineObject, Level, LevelTextPart, ListDefinition,
            ListInstance, ListItem, ObjectContent, Picture, RunFonts, RunStyle, Size, Suffix,
        };
        use crate::testing::{book, minimal};
        // Re-check of #648: in a table cell, a line of a list label and an inline picture
        // 30 pt high, the word after them going to the next line, is as tall as that line
        // without the label. The label adds its ascent, 9 pt, less than the picture; the
        // 20 pt paragraph mark adds nothing, as it adds nothing to the picture alone.
        let book = book(vec![minimal()]);
        let mut document = Document::default();
        let style = |size: f64| {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(size))
        };
        let (small, big) = (
            document.add_run_style(style(10.0)),
            document.add_run_style(style(20.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let level = Level::default()
            .with_text([LevelTextPart::Literal("A".into())])
            .with_suffix(Suffix::Tab);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let inlines = || {
            [
                Inline::Object(InlineObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(30.0), Pt(30.0)),
                )),
                Inline::text("AAAAAAAAAAAAAAA", small),
            ]
        };
        let labelled = Paragraph::new(big)
            .with_list(Some(ListItem::new(instance, 0, small)))
            .with_inlines(inlines());
        let plain = Paragraph::new(big).with_inlines(inlines());
        let first = |paragraph: &Paragraph| -> (usize, f64) {
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let location = Location::default();
            let label = paragraph.list().and_then(|item| {
                crate::lists::Counters::default().label(&document, &item, &location)
            });
            let layout = lay_out_in_cell(
                &document,
                (paragraph, label.as_ref()),
                (Pt(100.0), Narrower::default()),
                (&mut fonts, &mut shaper),
                &location,
                None,
            );
            let height = layout.lines.first().map_or(0.0, |line| line.height.0);
            (layout.lines.len(), height)
        };
        let (lines, labelled) = first(&labelled);
        assert_eq!(lines, 2);
        assert_eq!(labelled, first(&plain).1);
        assert_eq!(labelled, 30.0);
    }

    #[test]
    fn a_list_label_stands_at_the_bottom_of_the_line_of_a_low_picture() {
        use crate::fonts::Fonts;
        use crate::ir::{
            CompatMode, DocumentSettings, ImageData, ImageFormat, Inline, InlineObject, Level,
            LevelTextPart, LineSpacing, ListDefinition, ListInstance, ListItem, ObjectContent,
            ParagraphProps, Picture, RunFonts, RunStyle, Size, Spacing, Suffix,
        };
        use crate::testing::{book, minimal};
        // A picture 5 pt high in a run of 10 pt stands at the bottom of an empty line of that
        // run, ascent 9 pt and descent 2.5 pt, and so does the label before it: one of 10 pt
        // changes nothing, one of 20 pt makes the line its ascent, 18 pt, with no descent
        // below (E-label-picture-line, cases 1 and 13, #802). The 20 pt mark adds nothing.
        //
        // In mode 14 the 20 pt label makes the line as tall as a line of its text, 23 pt, and
        // so does a mark of 20 pt, whose empty line it is (E-label-picture-line-14, case 13;
        // E-line-multiple-mixed-14, case 5).
        //
        // In a line of at least 6 pt no empty line counts, and the label as it does in a single
        // one (a hypothesis).
        let book = book(vec![minimal()]);
        let style = |size: f64| {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(size))
        };
        let lines = |mode: CompatMode, mark_is_big: bool, label_is_big: bool, line| {
            let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
            let (small, big) = (
                document.add_run_style(style(10.0)),
                document.add_run_style(style(20.0)),
            );
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let level = Level::default()
                .with_text([LevelTextPart::Literal("A".into())])
                .with_suffix(Suffix::Tab);
            let list = document.add_list(ListDefinition::default().with_levels([level]));
            let instance = document.add_list_instance(ListInstance::new(list));
            let label = if label_is_big { big } else { small };
            let mark = if mark_is_big { big } else { small };
            let picture = InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(30.0), Pt(5.0)),
            );
            let spacing = Spacing::default().with_line(line);
            let paragraph = Paragraph::new(mark)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_list(Some(ListItem::new(instance, 0, label)))
                .with_inlines([Inline::Object(picture.with_style(Some(small)))]);
            let mut fonts = Fonts::new(&book);
            let location = Location::default();
            let label = paragraph.list().and_then(|item| {
                crate::lists::Counters::default().label(&document, &item, &location)
            });
            let layout = lay_out_in_cell(
                &document,
                (&paragraph, label.as_ref()),
                (Pt(200.0), Narrower::default()),
                (&mut fonts, &mut Shaper::new()),
                &location,
                None,
            );
            layout
                .lines
                .iter()
                .map(|line| (line.height.0, line.baseline.0))
                .collect::<Vec<_>>()
        };
        let (single, at_least) = (LineSpacing::Multiple(1.0), LineSpacing::AtLeast(Pt(6.0)));
        for (mode, mark_is_big, label_is_big, line, height) in [
            (CompatMode::Word2013, true, false, single, 11.5),
            (CompatMode::Word2013, true, true, single, 18.0),
            (CompatMode::Word2010, false, false, single, 11.5),
            (CompatMode::Word2010, false, true, single, 23.0),
            (CompatMode::Word2010, true, false, single, 23.0),
            (CompatMode::Word2013, true, false, at_least, 9.0),
            (CompatMode::Word2013, true, true, at_least, 18.0),
            (CompatMode::Word2010, true, false, at_least, 11.5),
            (CompatMode::Word2010, false, true, at_least, 23.0),
        ] {
            assert_eq!(
                lines(mode, mark_is_big, label_is_big, line),
                [(height, height)],
                "{mode:?}, 20 pt mark {mark_is_big}, label {label_is_big}, {line:?}"
            );
        }
    }

    #[test]
    fn a_line_with_position_tabs_is_measured_by_the_width_that_holds_it() {
        use crate::fonts::Fonts;
        use crate::ir::{
            Indent, Inline, PositionTab, PositionTabAlignment, PositionTabBase, RunFonts, RunStyle,
        };
        use crate::testing::{book, minimal};
        use PositionTabAlignment::{Center, End, Start};
        // The test font at 10 pt: `A` 6 pt.
        let book = book(vec![minimal()]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let none = Indent::default();
        let start = none.with_start(Pt(10.0)).with_end(Pt(4.0));
        let end = none.with_end(Pt(20.0));
        let only_start = none.with_start(Pt(10.0));
        let hanging = none.with_start(Pt(20.0)).with_first_line(Pt(-12.0));
        let (margins, indents) = (PositionTabBase::Margins, PositionTabBase::Indents);
        type Tabbed<'a> = (PositionTabAlignment, &'a str);
        // The text before the first tab, the tabs, each with the text after it, their base
        // and the indents; the width, and the lines the paragraph takes in it.
        let cases: [(&str, &[Tabbed<'_>], _, _, f64, usize); 19] = [
            // A tab to the end takes no room of its own.
            ("AA", &[(End, "A")], margins, none, 18.0, 1),
            // The middle of the column is not before the end of the text before the tab.
            ("AAAAA", &[(Center, "A")], margins, none, 60.0, 1),
            ("A", &[(Center, "AAAAA")], margins, none, 36.0, 1),
            // Centred text leaves the text at the end its room, on both sides alike.
            ("AA", &[(Center, "AA"), (End, "A")], margins, none, 30.0, 1),
            (
                "A",
                &[(Center, "A"), (End, "AAAAA")],
                margins,
                none,
                66.0,
                1,
            ),
            // Between indents of 10 and 4: the middle is 5 pt right of the column's, and the
            // text ends 4 pt before its edge.
            ("AAAAA", &[(Center, "A")], indents, start, 70.0, 1),
            ("A", &[(End, "A")], indents, start, 26.0, 1),
            // The text ends at the end indent for both bases.
            ("AAAA", &[(End, "AAAA")], margins, end, 68.0, 1),
            ("AAAA", &[(End, "AAAA")], indents, end, 68.0, 1),
            // The first line starts at 8, and the tab goes from 14 to the indent at 20.
            ("A", &[(Start, "AA")], indents, hanging, 32.0, 1),
            // An ordinary tab after centred text goes to a stop that depends on the column:
            // the text before it ends at 41, its stop is 72, and the text after it 24 wide.
            ("AAAA", &[(Center, "AA\tAAAA")], margins, none, 96.0, 1),
            // One before the tab to the middle, to its stop at 36 in every column.
            ("A\tA", &[(Center, "A")], margins, none, 84.0, 1),
            // One after text at the end reaches the end of the line in every column, and the
            // text after it goes to the next.
            ("A", &[(End, "AA\tAA")], margins, none, 18.0, 2),
            // Spaces before a tab take room before its place.
            ("AAAA    ", &[(End, "A")], margins, end, 60.0, 1),
            // Past the start, and past the end after text at the end, a tab goes to the next
            // line in every column: the widest line counts.
            ("AA", &[(Start, "AAA")], margins, none, 18.0, 2),
            ("A", &[(End, "AA"), (Center, "A")], margins, none, 18.0, 2),
            // The next line starts at the start indent.
            (
                "A",
                &[(End, "A"), (Center, "AAAA"), (End, "A")],
                margins,
                only_start,
                40.0,
                2,
            ),
            // So does a second tab to the middle after text there, and text after a second
            // tab to the end.
            (
                "A",
                &[(Center, "AAAAA"), (Center, "A")],
                margins,
                none,
                36.0,
                2,
            ),
            ("A", &[(End, "A"), (End, "AAA")], margins, none, 18.0, 2),
        ];
        for (before, tabs, base, indent, width, lines) in cases {
            let mut inlines = Vec::new();
            for (index, text) in before.split('\t').enumerate() {
                inlines.extend((index > 0).then(|| Inline::tab(style)));
                inlines.push(Inline::text(text, style));
            }
            for &(alignment, text) in tabs {
                let tab = PositionTab::default()
                    .with_alignment(alignment)
                    .with_base(base);
                inlines.push(Inline::position_tab(tab, style));
                let mut parts = text.split('\t');
                inlines.extend(parts.next().map(|text| Inline::text(text, style)));
                for text in parts {
                    inlines.extend([Inline::tab(style), Inline::text(text, style)]);
                }
            }
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_indent(indent))
                .with_inlines(inlines);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let location = Location::default();
            let measured = content_widths(
                &document,
                (&paragraph, None),
                (&mut fonts, &mut shaper),
                &location,
                (None, Narrower::default()),
            );
            let mut count = |width: f64| {
                let with = (&mut fonts, &mut shaper);
                lay_out_in_cell(
                    &document,
                    (&paragraph, None),
                    (Pt(width), Narrower::default()),
                    with,
                    &location,
                    None,
                )
                .lines
                .len()
            };
            let case = (before, tabs, base);
            let found = measured.1.0;
            assert!((width..width + 0.02).contains(&found), "{case:?}: {found}");
            assert_eq!(count(found), lines, "{case:?}");
            assert_eq!(count(1000.0), lines, "{case:?}");
            if lines == 1 {
                assert!(count(width - 0.5) > 1, "{case:?}");
            }
        }
    }

    #[test]
    fn a_column_with_position_tabs_is_as_wide_as_its_lines_need() {
        use crate::fonts::Fonts;
        use crate::ir::{
            BreakClear, CompatMode, DocumentSettings, Indent, Inline, Level, LevelTextPart,
            ListDefinition, ListInstance, ListItem, PositionTab, PositionTabAlignment,
            PositionTabBase, RunFonts, RunStyle, Suffix, TabKind, TabStop,
        };
        use crate::testing::{book, minimal, with_hyphen, with_soft_hyphen};
        use CompatMode::{Word2007, Word2010, Word2013};
        use PositionTabAlignment::{Center, End, Start};
        // The test font at 10 pt: `Á` and the hyphen 6 pt, a space 2.5 pt; a tab stop every
        // 36 pt. In the content, `A` stands for `Á`, `l`, `c` and `r` for position tabs from
        // the margins and `L`, `C` and `R` for those from the indents.
        let book = book(vec![with_soft_hyphen(with_hyphen(minimal()))]);
        let measure = |mode, content: &str, label: Option<Suffix>, indent, stop| {
            let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let inlines: Vec<_> = content
                .chars()
                .map(|ch| {
                    let alignment = match ch.to_ascii_lowercase() {
                        'l' => Start,
                        'c' => Center,
                        'r' => End,
                        '\t' => return Inline::tab(style),
                        '\n' => return Inline::line_break(BreakClear::None, style),
                        '-' => return Inline::soft_hyphen(style),
                        'a' => return Inline::text("Á", style),
                        _ => return Inline::text(ch.to_string(), style),
                    };
                    let base = if ch.is_lowercase() {
                        PositionTabBase::Margins
                    } else {
                        PositionTabBase::Indents
                    };
                    let tab = PositionTab::default().with_alignment(alignment);
                    Inline::position_tab(tab.with_base(base), style)
                })
                .collect();
            let list = label.map(|suffix| {
                let level = Level::default()
                    .with_text([LevelTextPart::Literal("Á".into())])
                    .with_suffix(suffix);
                let list = document.add_list(ListDefinition::default().with_levels([level]));
                ListItem::new(
                    document.add_list_instance(ListInstance::new(list)),
                    0,
                    style,
                )
            });
            let stop: Option<(TabKind, f64)> = stop;
            let stops =
                stop.map(|(kind, at)| TabStop::default().with_position(Pt(at)).with_kind(kind));
            let paragraph = Paragraph::new(style)
                .with_props(
                    ParagraphProps::default()
                        .with_indent(indent)
                        .with_tabs(stops),
                )
                .with_list(list)
                .with_inlines(inlines);
            let location = Location::default();
            let label = paragraph.list().and_then(|item| {
                crate::lists::Counters::default().label(&document, &item, &location)
            });
            let content = (&paragraph, label.as_ref());
            let (mut fonts, mut shaper) = (Fonts::new(&book), Shaper::new());
            let with = (&mut fonts, &mut shaper);
            let width = content_widths(
                &document,
                content,
                with,
                &location,
                (None, Narrower::default()),
            )
            .1;
            let with = (&mut fonts, &mut shaper);
            let cell = lay_out_in_cell(
                &document,
                content,
                (width, Narrower::default()),
                with,
                &location,
                None,
            );
            (width.0, cell.lines.len())
        };
        let (space, tab, bare) = (
            Some(Suffix::Space),
            Some(Suffix::Tab),
            Some(Suffix::Nothing),
        );
        let none = Indent::default();
        let end = |at: f64| none.with_end(Pt(at));
        let start = |at: f64| none.with_start(Pt(at));
        let row = "AAAAAAAAArAAAA\t";
        // The content, the suffix of a list label `A` before it, the indents and a tab stop;
        // the width and the lines before mode 15, and in it.
        let cases = [
            // A row of a price list: a text, a number at the column's edge and an ordinary
            // tab. They take 78 pt, and the line goes on 10.8 or 5.4 pt past the column's
            // edge. Before mode 15 the tab reaches the end of the line. In mode 15 it needs
            // its stop, and from 97.2 or 102.6 on the stop at 108 lies on the line. With no
            // room past the edge, the tab goes to the next line in every column.
            (row, None, end(-10.8), None, (67.2, 1), (97.2, 1)),
            (row, None, end(-5.4), None, (72.6, 1), (102.6, 1)),
            (row, None, none, None, (78.0, 1), (78.0, 2)),
            // The first line starts 30 pt before the others, so that a column of 24 pt would
            // hold it, with the stop at 30. But the paragraph takes 37.2 pt for "AAA" on a
            // later line, and there the next stop is 72, on the line from 61.2 on.
            (
                "ArAAA\t",
                None,
                start(30.0).with_first_line(Pt(-30.0)).with_end(Pt(-10.8)),
                None,
                (37.2, 1),
                (61.2, 1),
            ),
            // A tab does not stay on the line after a space that hangs past the end; on the
            // next line, the space hangs at the end of the first.
            ("AAAArAAA \t", None, none, None, (44.5, 1), (42.0, 2)),
            // The space after a label takes room before a position tab, but a label past the
            // tab's place needs none; and the label's own tab reaches the end in every mode.
            ("r", space, none, None, (8.5, 1), (8.5, 1)),
            ("c", bare, none, None, (6.0, 1), (6.0, 1)),
            ("r", tab, none, None, (6.0, 1), (6.0, 1)),
            // Text after a tab has room once the tab goes to its stop, 36 pt; without text it
            // needs the stop in mode 15 only.
            ("AA\tAAr", None, none, None, (48.0, 1), (48.0, 1)),
            ("AAAA\tr", None, none, None, (24.0, 1), (36.0, 1)),
            // An end stop past the end is at the end in mode 15; a centre or decimal one is
            // not.
            (
                "A\tAAr",
                None,
                none,
                Some((TabKind::End, 100.0)),
                (100.0, 1),
                (18.0, 1),
            ),
            (
                "A\tAAr",
                None,
                none,
                Some((TabKind::Decimal, 100.0)),
                (100.0, 1),
                (100.0, 1),
            ),
            (
                "A\tAAr",
                None,
                none,
                Some((TabKind::Center, 100.0)),
                (106.0, 1),
                (106.0, 1),
            ),
            // The line starts in the column, also where only a tab is on it.
            (
                "\tr",
                None,
                start(40.0).with_end(Pt(10.0)),
                None,
                (50.0, 1),
                (82.0, 1),
            ),
            // Each line of a break counts.
            ("AAAArA\nA", None, none, None, (30.0, 2), (30.0, 2)),
            ("ArA\nAAAA", None, none, None, (24.0, 2), (24.0, 2)),
            // The first line ends at the soft hyphen, whose hyphen is at 36 + 6 + 6, within the
            // 20 pt past the column's edge.
            ("ArA\tA-AAA", None, end(-20.0), None, (28.0, 2), (28.0, 2)),
            // After text at the column's edge it has no room for the hyphen in any column, before
            // a tab that goes to the next line, where in mode 15 it needs its stop at 36; nor has
            // one right after a tab.
            ("ArA-lA", None, none, None, (12.0, 2), (12.0, 2)),
            ("ArA-\tA", None, none, None, (12.0, 2), (42.0, 2)),
            ("rr-AAAA", None, none, None, (24.0, 2), (24.0, 2)),
            // At the paragraph's end it draws none, and hangs with the space before it.
            ("rAAA -", None, none, None, (18.0, 1), (18.0, 1)),
            // A tab after centred text, to a stop before the middle between the indents: 72
            // in this column, in some wider ones past that middle.
            ("AcA\tC", None, start(32.0), None, (112.0, 1), (112.0, 1)),
            // So does a space after text take room before a tab to a place past the end.
            (
                "AA L",
                None,
                start(40.0).with_first_line(Pt(-40.0)),
                None,
                (14.5, 1),
                (14.5, 1),
            ),
            // Text after a second tab to the end goes to the next line in every column, and
            // there with all that follows before mode 15. In mode 15 the ordinary tab does.
            ("r\trARAA AAA", None, none, None, (38.5, 2), (42.0, 3)),
            // An end indent past the middle of the column: the middle is at the end of the
            // line, and centred text needs its half after it, 43 + 3 + 40.
            ("cR", None, end(40.0), None, (40.0, 1), (40.0, 1)),
            ("cA", None, end(40.0), None, (86.0, 1), (86.0, 1)),
        ];
        for (content, label, indent, stop, old, new) in cases {
            for (mode, (width, lines)) in [(Word2007, old), (Word2010, old), (Word2013, new)] {
                let found = measure(mode, content, label, indent, stop);
                let case = (mode, content, label, indent, found);
                assert!((width..width + 0.02).contains(&found.0), "{case:?}");
                assert_eq!(found.1, lines, "{case:?}");
            }
        }
        // Two tabs, to stops at 296 and 324, and a space, which has no room before the last
        // tab in any column narrower than that.
        let far = Some((TabKind::End, 296.0));
        let found = measure(Word2007, "\t\t rL", None, start(10.0), far);
        assert!((326.5..326.52).contains(&found.0), "{found:?}");
        assert_eq!(found.1, 2);
    }

    #[test]
    fn a_column_fitted_to_position_tabs_wraps_no_more_than_a_wide_one() {
        use crate::fonts::Fonts;
        use crate::ir::{
            Alignment, CompatMode, DocumentSettings, Indent, Inline, PositionTab,
            PositionTabAlignment, PositionTabBase, RunFonts, RunStyle,
        };
        use crate::testing::{book, minimal};
        // Every order of up to three of these tabs and an ordinary one, with short and long
        // texts between them, in paragraphs with and without indents, before mode 15 and in it.
        let book = book(vec![minimal()]);
        for mode in [
            CompatMode::Word2007,
            CompatMode::Word2010,
            CompatMode::Word2013,
        ] {
            let settings = DocumentSettings::default().with_compat_mode(mode);
            let mut document = Document::new(settings);
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let bases = [PositionTabBase::Margins, PositionTabBase::Indents];
            let alignments = [
                PositionTabAlignment::Start,
                PositionTabAlignment::Center,
                PositionTabAlignment::End,
            ];
            let mut tabs = vec![None, Some(Inline::tab(style))];
            for (base, alignment) in bases
                .into_iter()
                .flat_map(|base| alignments.map(|a| (base, a)))
            {
                let tab = PositionTab::default()
                    .with_alignment(alignment)
                    .with_base(base);
                tabs.push(Some(Inline::position_tab(tab, style)));
            }
            let texts = ["A", "AAAA AAA", "", "AA A ", "AAAAAAAA"];
            let none = Indent::default();
            let hanging = none.with_start(Pt(20.0)).with_first_line(Pt(-12.0));
            let indents = [none, none.with_end(Pt(20.0)), hanging.with_end(Pt(-20.0))];
            let (mut fonts, mut shaper) = (Fonts::new(&book), Shaper::new());
            let location = Location::default();
            let count = tabs.len().pow(3);
            for index in 0..count * indents.len() {
                let choice =
                    |radix: usize| tabs.get(index / tabs.len().pow(radix as u32) % tabs.len());
                let mut inlines = Vec::new();
                // The room the texts need, on both sides of the middle, the indents, and a tab
                // interval for each of the ordinary tabs.
                let mut room = 2.0 * 18.0 + 40.0;
                for place in 0..3 {
                    let text = texts.get((index * 7 + place * 3) % texts.len()).unwrap();
                    inlines.push(Inline::text(*text, style));
                    room += 2.0 * 6.0 * text.len() as f64 + 36.0;
                    inlines.extend(choice(place).unwrap().clone());
                }
                inlines.push(Inline::text("AAA", style));
                let indent = indents.get(index / count).unwrap();
                let props = ParagraphProps::default().with_indent(*indent);
                let paragraph = Paragraph::new(style).with_inlines(inlines);
                let justified = props.clone().with_alignment(Alignment::Both);
                let justified = paragraph.clone().with_props(justified);
                let paragraph = paragraph.with_props(props);
                let mut measure = |paragraph: &Paragraph| {
                    let with = (&mut fonts, &mut shaper);
                    content_widths(
                        &document,
                        (paragraph, None),
                        with,
                        &location,
                        (None, Narrower::default()),
                    )
                    .1
                };
                let width = measure(&paragraph);
                // A line that may narrow its spaces takes the room of the spaces it has.
                assert_eq!(measure(&justified), width);
                assert!(width.0 <= room, "{width:?}: {:?}", paragraph.inlines());
                let mut ends = |width: Pt| {
                    let with = (&mut fonts, &mut shaper);
                    let cell = lay_out_in_cell(
                        &document,
                        (&paragraph, None),
                        (width, Narrower::default()),
                        with,
                        &location,
                        None,
                    );
                    cell.lines
                        .iter()
                        .map(|line| line.range.end)
                        .collect::<Vec<_>>()
                };
                // Each line reaches as far as in a wide column, or on to the text after.
                let (found, wide) = (ends(width), ends(Pt(1.0e5)));
                assert!(
                    found.len() <= wide.len() && found.iter().zip(&wide).all(|(a, b)| a >= b),
                    "{mode:?} {width:?}: {found:?} {wide:?} {:?}",
                    paragraph.inlines()
                );
                // A line that is the only one has no more room than it needs.
                if found.len() == 1 && wide.len() == 1 {
                    assert!(
                        ends(Pt(width.0 - 0.1)).len() > 1,
                        "{mode:?} {width:?}: {:?}",
                        paragraph.inlines()
                    );
                }
            }
            assert_eq!(fonts.into_report().entries().len(), 0);
        }
    }

    #[test]
    fn a_list_label_beside_text_adds_no_room_to_multiple_line_spacing() {
        use crate::fonts::Fonts;
        use crate::ir::{
            DocumentSettings, ImageData, ImageFormat, Inline, InlineObject, Level, LevelTextPart,
            LineSpacing, ListDefinition, ListInstance, ListItem, ObjectContent, ParagraphProps,
            Picture, RunFonts, RunStyle, Size, Spacing, Suffix,
        };
        use crate::testing::{book, minimal};
        // A 20 pt label, ascent 18 pt, before 10 pt text, whose line is 11.5 pt and whose
        // descent is 2.5 pt: a single line of 20.5 pt, to which 2 lines add the text's 11.5 pt
        // (form-gsa-pacs-series-form, page 8, in mode 15; contract-hhs-teaming-agreement,
        // page 4, in mode 14).
        let book = book(vec![minimal()]);
        let style = |size: f64| {
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(size))
        };
        let measure =
            |mode: CompatMode, (text, picture): (bool, bool), suffix: Suffix, factor: f64| {
                let mut document =
                    Document::new(DocumentSettings::default().with_compat_mode(mode));
                let (small, big) = (
                    document.add_run_style(style(10.0)),
                    document.add_run_style(style(20.0)),
                );
                let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
                let level = Level::default()
                    .with_text([LevelTextPart::Literal("A".into())])
                    .with_suffix(suffix);
                let list = document.add_list(ListDefinition::default().with_levels([level]));
                let instance = document.add_list_instance(ListInstance::new(list));
                let object = InlineObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(30.0), Pt(5.0)),
                );
                let mut content = Vec::new();
                content.extend(picture.then(|| Inline::Object(object.with_style(Some(small)))));
                content.extend(text.then(|| Inline::text("A", small)));
                let spacing = Spacing::default().with_line(LineSpacing::Multiple(factor));
                let paragraph = Paragraph::new(small)
                    .with_props(ParagraphProps::default().with_spacing(spacing))
                    .with_list(Some(ListItem::new(instance, 0, big)))
                    .with_inlines(content);
                let location = Location::default();
                let label = paragraph.list().and_then(|item| {
                    crate::lists::Counters::default().label(&document, &item, &location)
                });
                let layout = lay_out_with(
                    &document,
                    (&paragraph, label.as_ref()),
                    Pt(200.0),
                    (&mut Fonts::new(&book), &mut Shaper::new()),
                    &location,
                    None,
                );
                let line = layout.lines.first().expect("a line");
                (line.height.0, line.baseline.0, line.below_text.0)
            };
        // A picture of 5 pt between them changes nothing (a hypothesis).
        for mode in [CompatMode::Word2010, CompatMode::Word2013] {
            for suffix in [Suffix::Tab, Suffix::Nothing] {
                for picture in [false, true] {
                    let content = (true, picture);
                    assert_eq!(measure(mode, content, suffix, 1.0), (20.5, 18.0, 0.0));
                    assert_eq!(
                        measure(mode, content, suffix, 2.0),
                        (32.0, 18.0, 11.5),
                        "{mode:?}, {suffix:?}, a picture {picture}"
                    );
                }
            }
        }
        // On a line of a picture alone the label counts, in mode 15 with its ascent and
        // before with its whole line (hypotheses).
        assert_eq!(
            measure(CompatMode::Word2013, (false, true), Suffix::Tab, 2.0),
            (36.0, 18.0, 18.0)
        );
        assert_eq!(
            measure(CompatMode::Word2010, (false, true), Suffix::Tab, 2.0),
            (46.0, 23.0, 23.0)
        );
    }

    #[test]
    fn a_paragraph_is_measured_by_its_widest_word_and_its_widest_line() {
        use crate::fonts::Fonts;
        use crate::ir::{
            BreakClear, Indent, Inline, PositionTab, PositionTabBase, RunFonts, RunStyle,
        };
        use crate::testing::{book, minimal};
        // The test font at 10 pt: `A` 6 pt, a space 2.5 pt.
        let book = book(vec![minimal()]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let measure = |inlines: Vec<Inline>, indent: Indent| {
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_indent(indent))
                .with_inlines(inlines);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let (min, max) = content_widths(
                &document,
                (&paragraph, None),
                (&mut fonts, &mut shaper),
                &Location::default(),
                (None, Narrower::default()),
            );
            (min.0, max.0)
        };
        let text = |text: &str| vec![Inline::text(text, style)];
        // The widest word, and the whole line; spaces at the end of either take no room.
        assert_eq!(measure(text("A AAA AA  "), Indent::default()), (18.0, 41.0));
        // A line break ends a line, and the widest line counts.
        let broken = vec![
            Inline::text("AAAA", style),
            Inline::line_break(BreakClear::None, style),
            Inline::text("A A", style),
        ];
        assert_eq!(measure(broken, Indent::default()), (24.0, 24.0));
        // Indents count, the first line's for the first word and line.
        let indent = Indent::default()
            .with_start(Pt(10.0))
            .with_end(Pt(5.0))
            .with_first_line(Pt(20.0));
        assert_eq!(measure(text("AA AAAA"), indent), (47.0, 73.5));
        // A first line that hangs out far: its line alone is narrower than the second
        // word on a line of its own, and the widest line is never narrower than that.
        let hanging = Indent::default()
            .with_start(Pt(30.0))
            .with_first_line(Pt(-30.0));
        assert_eq!(measure(text("A AAAA"), hanging), (54.0, 54.0));
        // Review of #415: spaces at the start (5 pt) stay on the first line, and the word
        // after them goes to the next line if it does not fit there; its minimum is the
        // narrower of the two, the narrowest width at which the line breaker keeps it
        // whole, and half a point less breaks it. A first line that hangs 30 pt out keeps
        // the word: 5 + 24; one indented 20 pt sends it on: 24.
        let lines_at = |indent: Indent, width: f64| {
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_indent(indent))
                .with_inlines(text("  AAAA"));
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            lay_out(
                &document,
                &paragraph,
                Pt(width),
                &mut fonts,
                &mut shaper,
                &Location::default(),
            )
            .lines
            .len()
        };
        let indented = Indent::default().with_first_line(Pt(20.0));
        for (indent, min, lines) in [(hanging, 29.0, 1), (indented, 24.0, 2)] {
            assert_eq!(measure(text("  AAAA"), indent).0, min, "{indent:?}");
            assert_eq!(lines_at(indent, min), lines, "{indent:?} at {min}");
            assert!(
                lines_at(indent, min - 0.5) > lines,
                "{indent:?} below {min}"
            );
        }
        // A paragraph that starts with a line break puts its word on the second line, from
        // the start indent: 30 + 24 with the hanging first line.
        let after_break = || {
            vec![
                Inline::line_break(BreakClear::None, style),
                Inline::text("AAAA", style),
            ]
        };
        assert_eq!(measure(after_break(), hanging).0, 54.0);
        // One that starts with a page break puts it on the first line of its text, whose
        // indent counts (#791).
        let after_page = || vec![Inline::page_break(style), Inline::text("AAAA", style)];
        assert_eq!(measure(after_page(), hanging), (24.0, 24.0));
        assert_eq!(measure(after_page(), indented), (44.0, 44.0));
        // So it does before an absolute position tab: the text ends at 20 + 6, before the
        // place of the tab, the indent at 30, where 12 pt follow.
        let tab = PositionTab::default().with_base(PositionTabBase::Indents);
        let tabbed = vec![
            Inline::page_break(style),
            Inline::text("A", style),
            Inline::position_tab(tab, style),
            Inline::text("AA", style),
        ];
        let out = Indent::default()
            .with_start(Pt(30.0))
            .with_first_line(Pt(-10.0));
        assert!((42.0..42.02).contains(&measure(tabbed, out).1));
        // The widest line counts its own indent: the first line indented 20 pt, the second
        // not.
        let two = vec![
            Inline::text("AA", style),
            Inline::line_break(BreakClear::None, style),
            Inline::text("AAAA", style),
        ];
        assert_eq!(measure(two, indented).1, 32.0);
        // Nothing at all takes no room.
        assert_eq!(measure(Vec::new(), Indent::default()), (0.0, 0.0));
    }

    #[test]
    fn a_word_that_ends_at_a_soft_hyphen_is_measured_with_its_hyphen() {
        use crate::fonts::Fonts;
        use crate::ir::{Inline, RunFonts, RunStyle};
        use crate::testing::{book, minimal, with_hyphen, with_soft_hyphen};
        // Review of #415: a column at its minimum holds the hyphen too. In this font the
        // hyphen is 6 pt, as is `Á`: `ÁÁÁ` and its hyphen make 24 pt.
        let book = book(vec![with_soft_hyphen(with_hyphen(minimal()))]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::text("ÁÁÁ", style),
            Inline::soft_hyphen(style),
            Inline::text("ÁÁ", style),
        ]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let (min, max) = content_widths(
            &document,
            (&paragraph, None),
            (&mut fonts, &mut shaper),
            &Location::default(),
            (None, Narrower::default()),
        );
        assert_eq!((min.0, max.0), (24.0, 30.0));
    }
}
