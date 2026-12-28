//! Floating tables on pages (`crate::ir::TablePosition`, `display::table_position`): pages
//! of 300 by 200 pt with margins of 20, their header and footer 10 pt from the edges, and
//! exact lines of 20 pt of the test font at 10 pt, whose `A` is 6 pt and space 2.5 pt. A
//! line's baseline is 16 pt below its top.

use officewright_core::{Color, PageSize, Pt};

use super::wrap_tests::{parts, words_per_part};
use super::{Page, Paginated, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    Alignment, AnchorHorizontalAlign, AnchorVerticalAlign, Block, Border, BorderSide, Cell,
    CellMargins, ColorValue, CompatMode, Document, DocumentSettings, Field, FieldKind,
    HeaderFooterSet, HorizontalAnchor, HorizontalPlacement, HorizontalReference, Inline, Insets,
    LineSpacing, Margins, PageSetup, Paragraph, ParagraphBorders, ParagraphProps, PreferredWidth,
    Row, RowHeight, RunFonts, RunStyle, RunStyleId, Section, Shading, Spacing, Table,
    TableAlignment, TableBorders, TableLayout, TablePosition, TableProps, Underline,
    VerticalAnchor, VerticalPlacement, VerticalReference,
};
use crate::ir::{
    ImageData, ImageFormat, Indent, InlineObject, ObjectContent, Picture, Size, TabLeader, TabStop,
};
use crate::report::{LayoutReport, ReportKind};
use crate::shape::Shaper;
use crate::testing::{book, minimal, renamed, with_period, with_symbol_cmap};

pub(super) const IN_THE_TEXT: &str =
    "floating tables are laid out in the text where they are anchored";
const NOT_AROUND: &str = "text does not wrap around the floating objects of headers, footers and \
                          notes yet: it runs over or under them";
pub(super) const ABOVE: &str = "text above the paragraph that anchors a floating object does not wrap around \
                    it yet: it runs over or under it";
pub(super) const NOT_APART: &str = "floating tables that may not overlap others are not moved apart yet \
                         (w:tblOverlap): they run over each other where their places meet";
pub(super) const NOTE_OVER: &str = "the text of footnotes does not wrap around the floating objects and \
                         tables of the body yet: it runs over or under them";

pub(super) const PAST_THE_PAGE: &str = "a floating table, or what it holds, reaches past an edge of its \
                             page, and does not show there";

pub(super) fn setup() -> PageSetup {
    PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0))
            .with_header(Pt(10.0))
            .with_footer(Pt(10.0)),
    )
}

/// Exact lines of 20 pt with this space before and after the paragraph.
pub(super) fn spaced(before: f64, after: f64) -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(before))
            .with_after(Pt(after)),
    )
}

/// A paragraph of this text with these properties.
pub(super) fn text(style: RunStyleId, text: &str, props: ParagraphProps) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines([Inline::text(text, style)])
        .into()
}

/// A line of this text.
pub(super) fn line(style: RunStyleId, content: &str) -> Block {
    text(style, content, spaced(0.0, 0.0))
}

/// Where a table is: from this reference across and down.
pub(super) fn from(
    across: (HorizontalReference, HorizontalPlacement),
    down: (VerticalReference, VerticalPlacement),
) -> TablePosition {
    TablePosition::default()
        .with_horizontal(
            HorizontalAnchor::default()
                .with_relative_to(across.0)
                .with_placement(across.1),
        )
        .with_vertical(
            VerticalAnchor::default()
                .with_relative_to(down.0)
                .with_placement(down.1),
        )
}

/// A table this far from the page's left and top edges.
pub(super) fn on_page(x: f64, y: f64) -> TablePosition {
    from(
        (
            HorizontalReference::Page,
            HorizontalPlacement::Offset(Pt(x)),
        ),
        (VerticalReference::Page, VerticalPlacement::Offset(Pt(y))),
    )
}

/// A table this far from the left margin and from the top of the paragraph after it.
pub(super) fn from_text(x: f64, y: f64) -> TablePosition {
    from(
        (
            HorizontalReference::Column,
            HorizontalPlacement::Offset(Pt(x)),
        ),
        (
            VerticalReference::Paragraph,
            VerticalPlacement::Offset(Pt(y)),
        ),
    )
}

/// A row of exact `height` of one cell that holds `T`.
pub(super) fn row(style: RunStyleId, height: f64) -> Row {
    Row::default()
        .with_height(RowHeight::Exact(Pt(height)))
        .with_cells([Cell::default().with_blocks([line(style, "T")])])
}

/// The colour of the tables.
fn shade() -> Color {
    Color::rgb(1, 2, 3)
}

/// A shaded table of fixed layout, one column `width` wide of `rows`, its cells' side
/// margins 5 pt, at `position`.
pub(super) fn table_of(rows: Vec<Row>, width: f64, position: Option<TablePosition>) -> Table {
    Table::default()
        .with_props(
            TableProps::default()
                .with_layout(TableLayout::Fixed)
                .with_cell_margins(CellMargins::default().with_start(Pt(5.0)).with_end(Pt(5.0)))
                .with_shading(Some(Shading::default().with_fill(ColorValue::Rgb(shade()))))
                .with_position(position),
        )
        .with_grid([Pt(width)])
        .with_rows(rows)
}

/// A table of one row at `position`, `size` wide and tall.
pub(super) fn floating(style: RunStyleId, size: (f64, f64), position: TablePosition) -> Block {
    table_of(vec![row(style, size.1)], size.0, Some(position)).into()
}

/// A document of this mode of the test font at 10 pt with the sections `make` gives.
pub(super) fn document(
    mode: CompatMode,
    make: impl FnOnce(RunStyleId) -> Vec<Section>,
) -> Document {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    for section in make(style) {
        document.add_section(section);
    }
    document
}

fn lay(document: &Document) -> (Paginated, LayoutReport) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let laid = paginate(document, &mut fonts, &mut shaper, 100).expect("pages");
    (laid, fonts.into_report())
}

/// What `report` says is laid out otherwise than Word does, with where it is.
pub(super) fn messages(report: &LayoutReport) -> Vec<(String, String)> {
    report
        .entries()
        .iter()
        .filter(|entry| entry.kind() == ReportKind::FeatureUnsupported)
        .map(|entry| (entry.location().to_string(), entry.message().to_owned()))
        .collect()
}

/// The boxes of the tables of `page`, by their shading, in the order they are drawn: left,
/// top, right and bottom.
pub(super) fn tables(page: &Page) -> Vec<[f64; 4]> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Rect {
                at,
                width,
                height,
                color,
            } if *color == shade() => Some([at.x.0, at.y.0, at.x.0 + width.0, at.y.0 + height.0]),
            _ => None,
        })
        .collect()
}

/// Where the text `wanted` starts on `page`, each time it is drawn: its x and baseline.
pub(super) fn starts(page: &Page, wanted: &str) -> Vec<(f64, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => {
                let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                (text == wanted).then_some((run.origin.x.0, run.origin.y.0))
            }
            _ => None,
        })
        .collect()
}

/// A section whose header holds `header`, and whose body is a line `B`.
fn headed(style: RunStyleId, header: Vec<Block>) -> Vec<Section> {
    vec![
        Section::new(setup())
            .with_headers(HeaderFooterSet::default().with_primary(header))
            .with_blocks([line(style, "B")]),
    ]
}

/// The first page of a document of mode `mode` whose header is what `header` gives, and
/// its report.
fn header_page(
    mode: CompatMode,
    header: impl Fn(RunStyleId) -> Vec<Block>,
) -> (Page, Vec<(String, String)>) {
    let document = document(mode, |style| headed(style, header(style)));
    let (mut laid, report) = lay(&document);
    (laid.pages.remove(0), messages(&report))
}

#[test]
fn a_floating_table_in_a_header_is_drawn_at_its_place_and_takes_no_room() {
    // The headers of the usability documents of the HHS: a table at the page's top, over
    // the header's distance. Word starts the paragraph after it at that distance, as if
    // there were none, and the body at the top margin.
    let (page, report) = header_page(CompatMode::Word2007, |style| {
        vec![
            floating(style, (150.0, 60.0), on_page(30.0, 100.0)),
            line(style, "A"),
        ]
    });
    // In Word 2007's mode the text of its first cell is at the position.
    assert_eq!(tables(&page), [[25.0, 100.0, 175.0, 160.0]]);
    assert_eq!(starts(&page, "T"), [(30.0, 116.0)]);
    assert_eq!(starts(&page, "A"), [(20.0, 26.0)]);
    // The header's line ends at 30, past the top margin.
    assert_eq!((page.body.top, page.body.bottom), (Pt(30.0), Pt(180.0)));
    assert_eq!(report, []);
}

#[test]
fn a_floating_table_s_edge_or_text_is_at_its_place_by_the_mode() {
    // `form-gsa-reseller-form` (Word 2007's mode) and `E-table-float-align` case 01 (Word
    // 2013's): there the outer edge of the start border is at the position, here the text.
    // Down, the top border's outer edge is there in both. Neither its alignment nor its
    // indent moves it.
    let start = |mode| {
        let (page, _) = header_page(mode, |style| {
            let line = BorderSide::Line(Border::default().with_width(Pt(2.0)));
            let table = table_of(vec![row(style, 40.0)], 100.0, Some(on_page(30.0, 90.0)));
            let props = table
                .props()
                .clone()
                .with_borders(TableBorders::default().with_top(line).with_start(line))
                .with_indent(Pt(50.0))
                .with_alignment(TableAlignment::End);
            vec![table.with_props(props).into(), self::line(style, "A")]
        });
        starts(&page, "T")
    };
    assert_eq!(start(CompatMode::Word2010), [(30.0, 90.0 + 2.0 + 16.0)]);
    assert_eq!(
        start(CompatMode::Word2013),
        [(30.0 + 1.0 + 5.0, 90.0 + 2.0 + 16.0)]
    );
}

#[test]
fn a_floating_table_is_aligned_between_the_edges_its_position_names() {
    // `E-table-float-center-margins`: centred on the page, or between the margins; here a
    // left margin of 60 and a right one of 20 tell them apart. At the right and at the
    // bottom the table ends at the edge.
    use HorizontalReference::{Column, Margin, Page as WholePage};
    let place = |mode, across: (HorizontalReference, AnchorHorizontalAlign), down| {
        let document = document(mode, |style| {
            let position = from(
                (across.0, HorizontalPlacement::Align(across.1)),
                (VerticalReference::Margin, VerticalPlacement::Align(down)),
            );
            let mut section = headed(
                style,
                vec![floating(style, (100.0, 40.0), position), line(style, "A")],
            );
            let setup = setup().with_margins(setup().margins().with_left(Pt(60.0)));
            vec![section.remove(0).with_page(setup)]
        });
        let (laid, _) = lay(&document);
        let [left, top, _, _] = tables(&laid.pages[0])[0];
        (left, top)
    };
    let (center, right) = (AnchorHorizontalAlign::Center, AnchorHorizontalAlign::Right);
    let (middle, bottom) = (AnchorVerticalAlign::Center, AnchorVerticalAlign::Bottom);
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        assert_eq!(place(mode, (WholePage, center), middle), (100.0, 80.0));
        assert_eq!(place(mode, (Margin, center), bottom), (120.0, 140.0));
        assert_eq!(place(mode, (Column, center), bottom), (120.0, 140.0));
        let past = if mode == CompatMode::Word2013 {
            0.0
        } else {
            5.0
        };
        assert_eq!(place(mode, (Margin, right), middle), (180.0 + past, 80.0));
        // Page 1 is odd, so its outer side is the right one.
        let outside = AnchorHorizontalAlign::Outside;
        assert_eq!(place(mode, (Margin, outside), middle), (180.0 + past, 80.0));
    }
    // At the left and on the inner side as at a distance of 0: pulled out by the cell's
    // margin before Word 2013's mode.
    for align in [AnchorHorizontalAlign::Left, AnchorHorizontalAlign::Inside] {
        let at = |mode| place(mode, (Margin, align), AnchorVerticalAlign::Top);
        assert_eq!(at(CompatMode::Word2010), (55.0, 20.0));
        assert_eq!(at(CompatMode::Word2013), (60.0, 20.0));
    }
}

#[test]
fn a_floating_table_at_the_right_ends_there_with_its_border_by_the_mode() {
    // The Word sweep: from Word 2013's mode on the outer edge of the border is on the edge;
    // before, the grid ends a cell margin of 5 pt past it.
    let end = |mode| {
        let (page, _) = header_page(mode, |style| {
            let line = BorderSide::Line(Border::default().with_width(Pt(4.0)));
            let position = from(
                (
                    HorizontalReference::Margin,
                    HorizontalPlacement::Align(AnchorHorizontalAlign::Right),
                ),
                (VerticalReference::Page, VerticalPlacement::Offset(Pt(90.0))),
            );
            let table = table_of(vec![row(style, 40.0)], 100.0, Some(position));
            let borders = TableBorders::default().with_start(line).with_end(line);
            let props = table.props().clone().with_borders(borders);
            vec![table.with_props(props).into(), self::line(style, "A")]
        });
        let [(text, _)] = starts(&page, "T")[..] else {
            panic!("the text of the table");
        };
        // The text is the cell's margin of 5 pt past the grid's start, 100 pt before its end.
        text - 5.0 + 100.0
    };
    assert_eq!(end(CompatMode::Word2010), 285.0);
    assert_eq!(end(CompatMode::Word2013), 278.0);
}

#[test]
fn a_floating_table_far_left_keeps_the_text_of_its_first_cell_on_the_page_before_2013() {
    // The Word sweep: the text before Word 2013's mode, the outer edge from it on. The
    // cell's margin is 5 pt.
    let start = |mode| {
        let (page, _) = header_page(mode, |style| {
            vec![
                floating(style, (100.0, 40.0), on_page(-50.0, 90.0)),
                line(style, "A"),
            ]
        });
        let [(text, _)] = starts(&page, "T")[..] else {
            panic!("the text of the table");
        };
        text
    };
    assert_eq!(start(CompatMode::Word2010), 0.0);
    assert_eq!(start(CompatMode::Word2013), 5.0);
}

#[test]
fn a_floating_table_that_would_end_below_the_page_ends_at_its_bottom() {
    // The footers of the usability documents of the HHS: a table 45.95 pt tall written
    // 747.15 pt from the top of a page of 792, which Word draws from 746.05.
    let place = |height: f64, y: f64| {
        let document = document(CompatMode::Word2013, |style| {
            vec![
                Section::new(setup())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![
                        floating(style, (100.0, height), on_page(30.0, y)),
                        line(style, "A"),
                    ]))
                    .with_blocks([line(style, "B")]),
            ]
        });
        let (laid, _) = lay(&document);
        let page = &laid.pages[0];
        // The footer's line stays above its distance from the bottom.
        assert_eq!(starts(page, "A"), [(20.0, 186.0)]);
        assert_eq!(page.body.bottom, Pt(170.0));
        let [_, top, _, bottom] = tables(page)[0];
        (top, bottom)
    };
    assert_eq!(place(40.0, 170.0), (160.0, 200.0));
    assert_eq!(place(40.0, 160.0), (160.0, 200.0));
    assert_eq!(place(40.0, 150.0), (150.0, 190.0));
    // One taller than the page starts at its top, or above it where it is written there.
    assert_eq!(place(250.0, 170.0), (0.0, 250.0));
    assert_eq!(place(250.0, -20.0), (-20.0, 230.0));
}

#[test]
fn a_floating_table_measured_from_the_text_is_measured_from_the_paragraph_after_it() {
    // The paragraph's top is above its space before, as for pictures: at the top of the
    // header 10 + 5; two tables there have the same paragraph. Below a paragraph with
    // space after it, the space before that goes past that space: the second paragraph's
    // first line is 12 pt below the first's bottom, its top 4 pt below it.
    let (page, report) = header_page(CompatMode::Word2013, |style| {
        vec![
            floating(style, (50.0, 20.0), from_text(100.0, 5.0)),
            floating(style, (50.0, 20.0), from_text(160.0, 0.0)),
            text(style, "A", spaced(12.0, 4.0)),
            floating(style, (50.0, 20.0), from_text(100.0, 5.0)),
            floating(style, (50.0, 20.0), from_text(160.0, 0.0)),
            text(style, "AA", spaced(12.0, 0.0)),
        ]
    });
    assert_eq!(starts(&page, "A"), [(20.0, 10.0 + 12.0 + 16.0)]);
    let below = 10.0 + 12.0 + 20.0;
    assert_eq!(starts(&page, "AA"), [(20.0, below + 12.0 + 16.0)]);
    assert_eq!(
        tables(&page),
        [
            [120.0, 15.0, 170.0, 35.0],
            [180.0, 10.0, 230.0, 30.0],
            [120.0, below + 4.0 + 5.0, 170.0, below + 4.0 + 25.0],
            [180.0, below + 4.0, 230.0, below + 4.0 + 20.0],
        ]
    );
    // The lines beside them are laid out through them, which is reported once.
    assert_eq!(
        report,
        [(
            "sections[0].headers.primary[0]".to_owned(),
            NOT_AROUND.to_owned()
        )]
    );
}

#[test]
fn paragraphs_around_a_floating_table_in_a_header_meet() {
    // The space between them is that of paragraphs one under the other, the larger of
    // the first's after and the second's before, and paragraphs with the same borders share
    // one box: the header is laid out as without the table.
    let laid = |table: bool| {
        header_page(CompatMode::Word2013, |style| {
            let boxed = |before, after| {
                let border = Some(Border::default().with_width(Pt(1.0)));
                spaced(before, after).with_borders(
                    ParagraphBorders::default()
                        .with_top(border)
                        .with_bottom(border)
                        .with_start(border)
                        .with_end(border),
                )
            };
            let mut blocks = vec![text(style, "A", boxed(0.0, 6.0))];
            if table {
                blocks.push(floating(style, (50.0, 20.0), on_page(100.0, 150.0)));
            }
            blocks.push(text(style, "AA", boxed(10.0, 0.0)));
            blocks
        })
        .0
    };
    let (with, without) = (laid(true), laid(false));
    assert_eq!(tables(&with), [[100.0, 150.0, 150.0, 170.0]]);
    assert_eq!(with.body, without.body);
    assert_eq!(starts(&with, "A"), starts(&without, "A"));
    assert_eq!(starts(&with, "AA"), starts(&without, "AA"));
    let lines = |page: &Page| -> Vec<DisplayItem> {
        page.items
            .iter()
            .filter(|item| matches!(item, DisplayItem::Rect { color, .. } if *color != shade()))
            .cloned()
            .collect()
    };
    assert!(!lines(&with).is_empty());
    assert_eq!(lines(&with), lines(&without));
}

#[test]
fn a_floating_table_without_a_paragraph_after_it_is_laid_out_in_the_text() {
    // At the end of the header, and before a table of the text: neither has an anchor, so
    // each takes its room between the header's lines, and is reported. The one with a
    // table that floats and a paragraph after it has its place.
    let (page, report) = header_page(CompatMode::Word2013, |style| {
        vec![
            floating(style, (100.0, 20.0), on_page(100.0, 150.0)),
            table_of(vec![row(style, 20.0)], 50.0, None).into(),
            floating(style, (30.0, 20.0), on_page(100.0, 150.0)),
            floating(style, (40.0, 20.0), on_page(200.0, 150.0)),
            line(style, "A"),
            floating(style, (60.0, 20.0), on_page(100.0, 150.0)),
        ]
    });
    assert_eq!(
        tables(&page),
        [
            [20.0, 10.0, 120.0, 30.0],
            [20.0, 30.0, 70.0, 50.0],
            [100.0, 150.0, 130.0, 170.0],
            [200.0, 150.0, 240.0, 170.0],
            [20.0, 70.0, 80.0, 90.0],
        ]
    );
    assert_eq!(starts(&page, "A"), [(20.0, 66.0)]);
    // Reported once, at the first of them.
    assert_eq!(
        report,
        [(
            "sections[0].headers.primary[0]".to_owned(),
            IN_THE_TEXT.to_owned()
        )]
    );
}

#[test]
fn text_beside_a_floating_table_of_a_header_is_reported_and_only_that() {
    // The header's line is from 10 to 30: a table from 30 on touches it, one whose text
    // keeps 5 pt from its top is within 5 pt of it, and one that ends at 10 is above it. The
    // body's line is 60 pt further down.
    let reported = |x: f64, y: f64, distances: Insets| {
        let document = document(CompatMode::Word2013, |style| {
            let position = on_page(x, y).with_distances(distances);
            let header = vec![floating(style, (20.0, 10.0), position), line(style, "A")];
            vec![
                Section::new(setup())
                    .with_headers(HeaderFooterSet::default().with_primary(header))
                    .with_blocks([text(style, "B", spaced(60.0, 0.0))]),
            ]
        });
        messages(&lay(&document).1)
            .iter()
            .any(|(_, message)| message == NOT_AROUND)
    };
    let reports = |y: f64, distances: Insets| reported(100.0, y, distances);
    let none = Insets::default();
    assert!(reports(20.0, none));
    assert!(!reports(30.0, none));
    assert!(reports(30.0, none.with_top(Pt(5.0))));
    assert!(!reports(0.0, none));
    assert!(reports(0.0, none.with_bottom(Pt(5.0))));
    // In the margins there is no text beside it.
    assert!(!reported(0.0, 20.0, none));
    assert!(!reported(280.0, 20.0, none));
    assert!(reported(0.0, 20.0, none.with_right(Pt(5.0))));
    // Beside an empty paragraph there is no text to lay out around it.
    let (_, report) = header_page(CompatMode::Word2013, |style| {
        vec![
            floating(style, (50.0, 10.0), on_page(100.0, 20.0)),
            Paragraph::new(style).with_props(spaced(0.0, 0.0)).into(),
        ]
    });
    assert_eq!(report, []);
}

#[test]
fn a_cut_header_draws_the_floating_tables_of_the_paragraphs_it_draws() {
    // A header of six lines of 20 pt and a table 200 pt tall that leaves the body no room
    // is drawn down to 0.4 of the page, 80 pt: four of its lines, and the tables anchored
    // to those, however tall. The table of a paragraph past the cut goes with it.
    let (page, _) = header_page(CompatMode::Word2013, |style| {
        let mut blocks = Vec::new();
        for (index, text) in ["A", "AA", "AAA", "AAAA", "AAAAA", "AAAAAA", "AAAAAAA"]
            .iter()
            .enumerate()
        {
            #[allow(clippy::cast_precision_loss)] // reason: a few tables.
            let width = 10.0 * (index + 1) as f64;
            blocks.push(floating(style, (width, 90.0), on_page(100.0, 60.0)));
            blocks.push(line(style, text));
        }
        blocks.push(line(style, "A"));
        blocks
    });
    let widths: Vec<f64> = tables(&page)
        .iter()
        .map(|[left, _, right, _]| right - left)
        .collect();
    assert_eq!(widths, [10.0, 20.0, 30.0, 40.0]);
    assert_eq!(starts(&page, "AAAA").len(), 1);
    assert_eq!(starts(&page, "AAAAA").len(), 0);
}

#[test]
fn a_paragraph_a_floating_table_comes_before_is_still_the_first_of_a_cut_header() {
    // The first line of a cut header is drawn however tall (`E-header-cut-first-line`).
    let (page, _) = header_page(CompatMode::Word2013, |style| {
        let tall = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(170.0))));
        vec![
            floating(style, (50.0, 10.0), on_page(100.0, 20.0)),
            text(style, "A", tall),
            line(style, "AA"),
        ]
    });
    assert_eq!(starts(&page, "A").len(), 1);
    assert_eq!(starts(&page, "AA").len(), 0);
    assert_eq!(tables(&page).len(), 1);
}

#[test]
fn a_floating_table_past_the_page_s_height_goes_with_its_paragraph() {
    // Paragraphs that would start past the page's height are left out of a header, and so
    // are the tables anchored to them.
    // The second starts there for the first's height, or for its own space before.
    for (height, before) in [(250.0, 0.0), (150.0, 60.0)] {
        let (page, _) = header_page(CompatMode::Word2013, |style| {
            let tall = ParagraphProps::default()
                .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(height))));
            vec![
                floating(style, (50.0, 10.0), on_page(100.0, 20.0)),
                text(style, "A", tall),
                floating(style, (60.0, 10.0), on_page(100.0, 20.0)),
                text(style, "AA", spaced(before, 0.0)),
            ]
        });
        assert_eq!(tables(&page), [[100.0, 20.0, 150.0, 30.0]]);
    }
}

#[test]
fn a_page_field_in_a_floating_table_of_a_footer_shows_each_page_s_number() {
    let document = document(CompatMode::Word2013, |style| {
        let number: Block = Paragraph::new(style)
            .with_props(spaced(0.0, 0.0))
            .with_inlines([Inline::Field(Field::new(FieldKind::Page, style))])
            .into();
        let row = Row::default().with_cells([Cell::default().with_blocks([number])]);
        let table = table_of(vec![row], 50.0, Some(on_page(100.0, 0.0)));
        vec![
            Section::new(setup())
                .with_footers(
                    HeaderFooterSet::default().with_primary(vec![table.into(), line(style, "A")]),
                )
                .with_blocks((0..20).map(|_| line(style, "B")).collect::<Vec<_>>()),
        ]
    });
    let (laid, _) = lay(&document);
    let shown: Vec<usize> = ["1", "2", "3"]
        .iter()
        .zip(&laid.pages)
        .map(|(number, page)| starts(page, number).len())
        .collect();
    assert_eq!(laid.pages.len(), 3);
    assert_eq!(shown, [1, 1, 1]);
}

#[test]
fn a_note_s_table_is_laid_out_in_the_note_whatever_its_position() {
    // Word reads no position of a table in a note (MS-OI29500 §17.4.57(b)).
    use crate::ir::{Note, NoteKind};
    let page = |position: Option<TablePosition>| {
        let mut document = document(CompatMode::Word2013, |_| Vec::new());
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let note = document.add_note(Note::new(
            NoteKind::Footnote,
            [
                table_of(vec![row(style, 20.0)], 50.0, position).into(),
                line(style, "A"),
            ],
        ));
        let reference = Paragraph::new(style)
            .with_props(spaced(0.0, 0.0))
            .with_inlines([
                Inline::text("B", style),
                Inline::note_reference(note, false, style),
            ]);
        document.add_section(Section::new(setup()).with_blocks([reference.into()]));
        let (laid, _) = lay(&document);
        let page = &laid.pages[0];
        (tables(page), starts(page, "A"))
    };
    let floating = page(Some(on_page(100.0, 20.0)));
    assert_eq!(floating.0.len(), 1);
    assert_eq!(floating, page(None));
}

/// A paragraph of exact lines of 20 pt of `count` words `AAAA`, 26.5 pt each with the space
/// after it: 9 fit the column's 260 pt, 3 fit 90 or 100.
pub(super) fn words(style: RunStyleId, count: usize) -> Block {
    line(style, &vec!["AAAA"; count].join(" "))
}

/// A document of Word 2013's mode whose one section holds what `make` gives, laid out: its
/// pages and its report.
fn body(make: impl FnOnce(RunStyleId) -> Vec<Block>) -> (Vec<Page>, Vec<(String, String)>) {
    body_in(CompatMode::Word2013, make)
}

/// [`body`] in `mode`.
fn body_in(
    mode: CompatMode,
    make: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> (Vec<Page>, Vec<(String, String)>) {
    let document = document(mode, |style| {
        vec![Section::new(setup()).with_blocks(make(style))]
    });
    let (laid, report) = lay(&document);
    (laid.pages, messages(&report))
}

/// The parts of the lines of `page`, those of the tables left out: where each starts
/// across, its baseline and its words.
pub(super) fn body_parts(page: &Page) -> Vec<(f64, f64, usize)> {
    let parts: Vec<_> = parts(page)
        .into_iter()
        .filter(|part| part.2 != "T")
        .collect();
    let counts = words_per_part(&parts);
    parts
        .iter()
        .zip(counts)
        .map(|(part, count)| (part.0, part.1, count))
        .collect()
}

/// A table of `count` rows of 30 pt, `width` wide, at `position`.
pub(super) fn tall(style: RunStyleId, count: usize, width: f64, position: TablePosition) -> Block {
    let rows = (0..count).map(|_| row(style, 30.0)).collect();
    table_of(rows, width, Some(position)).into()
}

/// The report of a table laid out in the text, at this block of the body.
pub(super) fn in_the_text(block: usize) -> (String, String) {
    (
        format!("sections[0].blocks[{block}]"),
        IN_THE_TEXT.to_owned(),
    )
}

#[test]
fn the_lines_of_the_body_go_on_at_both_sides_of_a_floating_table() {
    // `E-table-float-center-margins`: the paragraph after the table and the next one take
    // both sides of it, on the same lines. A table 60 by 50 from 120 to 180, 10 pt from the
    // text at its sides: 90 pt at each, 3 words, down to 70, so beside three lines.
    let (pages, report) = body(|style| {
        let sides = Insets::default().with_left(Pt(10.0)).with_right(Pt(10.0));
        vec![
            floating(
                style,
                (60.0, 50.0),
                on_page(120.0, 20.0).with_distances(sides),
            ),
            words(style, 4),
            words(style, 14),
        ]
    });
    let [page] = &pages[..] else {
        panic!("{} pages", pages.len());
    };
    assert_eq!(tables(page), [[120.0, 20.0, 180.0, 70.0]]);
    assert_eq!(
        body_parts(page),
        [
            (20.0, 36.0, 3),
            (190.0, 36.0, 1),
            (20.0, 56.0, 3),
            (190.0, 56.0, 3),
            (20.0, 76.0, 3),
            (190.0, 76.0, 3),
            (20.0, 96.0, 2),
        ]
    );
    assert_eq!(report, []);
    // The table is under the text.
    let first = |wanted: fn(&DisplayItem) -> bool| page.items.iter().position(wanted);
    assert_eq!(
        first(|item| matches!(item, DisplayItem::Rect { .. })),
        Some(0)
    );
}

#[test]
fn a_floating_table_as_wide_as_the_text_stands_between_its_lines() {
    // The GSA forms: a table 23.75 pt below the top of the paragraph after it, as wide as
    // the text. The lines that end above it stay there; the others go below it, in the
    // paragraph itself or in those after it. Here 25 pt, so from 45 to 75.
    let place = |blocks: fn(RunStyleId) -> Vec<Block>| {
        let (pages, report) = body(|style| {
            let mut all = vec![floating(style, (260.0, 30.0), from_text(0.0, 25.0))];
            all.extend(blocks(style));
            all
        });
        assert_eq!(report, []);
        assert_eq!(tables(&pages[0]), [[20.0, 45.0, 280.0, 75.0]]);
        body_parts(&pages[0])
    };
    let expected = [
        (20.0, 36.0, 9),
        (20.0, 91.0, 9),
        (20.0, 111.0, 9),
        (20.0, 131.0, 9),
    ];
    assert_eq!(place(|style| vec![words(style, 36)]), expected);
    // A line that ends within the table's distance above it goes below it.
    let (pages, _) = body(|style| {
        let above = from_text(0.0, 25.0).with_distances(Insets::default().with_top(Pt(6.0)));
        vec![floating(style, (260.0, 30.0), above), words(style, 9)]
    });
    assert_eq!(tables(&pages[0]), [[20.0, 45.0, 280.0, 75.0]]);
    assert_eq!(body_parts(&pages[0]), [(20.0, 91.0, 9)]);
    assert_eq!(
        place(|style| (0..4).map(|_| words(style, 9)).collect()),
        expected
    );
}

#[test]
fn a_floating_table_measured_from_the_text_starts_at_its_paragraph_s_top() {
    // Above the space before the paragraph, as a picture: the paragraph after the line from
    // 20 to 40 has 12 pt before it, and its text starts at 52. Two tables have the same
    // paragraph.
    let (pages, report) = body(|style| {
        vec![
            words(style, 1),
            floating(style, (50.0, 5.0), from_text(100.0, 0.0)),
            floating(style, (50.0, 5.0), from_text(160.0, 7.0)),
            text(style, "AA", spaced(12.0, 0.0)),
        ]
    });
    assert_eq!(
        tables(&pages[0]),
        [[120.0, 40.0, 170.0, 45.0], [180.0, 47.0, 230.0, 52.0]]
    );
    assert_eq!(
        body_parts(&pages[0]),
        [(20.0, 36.0, 1), (20.0, 52.0 + 16.0, 1)]
    );
    assert_eq!(report, []);
}

#[test]
fn text_above_the_paragraph_of_a_floating_table_runs_over_it_and_is_reported() {
    // `E-table-float-align` case 02: a table at the top margin, whose paragraph comes after
    // a heading that Word lays around it. The heading stays as it was placed.
    let (pages, report) = body(|style| {
        vec![
            words(style, 9),
            floating(style, (60.0, 30.0), on_page(120.0, 20.0)),
            words(style, 9),
        ]
    });
    assert_eq!(
        body_parts(&pages[0]),
        [
            (20.0, 36.0, 9),
            (20.0, 56.0, 3),
            (180.0, 56.0, 3),
            (20.0, 76.0, 3)
        ]
    );
    let [(location, message)] = &report[..] else {
        panic!("{report:?}");
    };
    assert_eq!(location, "sections[0].blocks[2]");
    assert!(message.starts_with("text above the paragraph that anchors a floating object"));
}

#[test]
fn a_floating_table_goes_to_the_page_of_its_paragraph() {
    // Five lines, then one kept with the paragraph after it, whose three lines stay
    // together: they go to the next page, and the table with them, from where it goes
    // around it. The first page keeps nothing of it.
    let kept = |style| {
        let props = spaced(0.0, 0.0).with_keep_next(true);
        text(style, "AA", props)
    };
    let together = |style| {
        let props = spaced(0.0, 0.0).with_keep_lines(true);
        text(style, &["AAAA"; 20].join(" "), props)
    };
    let (pages, report) = body(|style| {
        let mut blocks: Vec<Block> = (0..5).map(|_| words(style, 9)).collect();
        blocks.extend([
            kept(style),
            floating(style, (60.0, 30.0), on_page(120.0, 50.0)),
            together(style),
        ]);
        blocks
    });
    assert_eq!(pages.len(), 2);
    assert_eq!(tables(&pages[0]), [] as [[f64; 4]; 0]);
    assert_eq!(body_parts(&pages[0]).len(), 5);
    assert_eq!(pages[0].exclusions.len(), 0);
    assert_eq!(tables(&pages[1]), [[120.0, 50.0, 180.0, 80.0]]);
    assert_eq!(
        body_parts(&pages[1]),
        [
            (20.0, 36.0, 1),
            (20.0, 56.0, 3),
            (180.0, 56.0, 3),
            (20.0, 76.0, 3),
            (180.0, 76.0, 3),
            (20.0, 96.0, 8),
        ]
    );
    assert_eq!(report, []);

    // A page break before the paragraph takes the table along too.
    let (pages, report) = body(|style| {
        vec![
            words(style, 1),
            floating(style, (60.0, 30.0), from_text(100.0, 0.0)),
            text(
                style,
                "AAAA AAAA AAAA AAAA",
                spaced(0.0, 0.0).with_page_break_before(true),
            ),
        ]
    });
    assert_eq!(pages.len(), 2);
    assert_eq!(tables(&pages[0]), [] as [[f64; 4]; 0]);
    assert_eq!(tables(&pages[1]), [[120.0, 20.0, 180.0, 50.0]]);
    assert_eq!(body_parts(&pages[1]), [(20.0, 36.0, 3), (180.0, 36.0, 1)]);
    assert_eq!(report, []);
}

#[test]
fn a_floating_table_goes_with_a_first_line_that_does_not_fit() {
    // Eight lines fill the page: the paragraph after them starts the next, and its table,
    // for which this page has no room, has it there. It is drawn once, with the first of
    // the paragraph's ten lines, and the lines of the third page do not go around it.
    let (pages, report) = body(|style| {
        let mut blocks: Vec<Block> = (0..8).map(|_| words(style, 1)).collect();
        blocks.push(tall(style, 4, 60.0, from_text(200.0, 0.0)));
        blocks.push(words(style, 90));
        blocks
    });
    let drawn: Vec<usize> = pages.iter().map(|page| tables(page).len()).collect();
    assert_eq!(drawn, [0, 4, 0]);
    assert_eq!(body_parts(&pages[1])[0], (20.0, 36.0, 7));
    assert_eq!(body_parts(&pages[2])[0], (20.0, 36.0, 9));
    assert_eq!(report, []);
}

#[test]
fn a_floating_table_that_ends_below_the_text_is_laid_out_in_it_at_its_place_across() {
    // Four lines end at 100, and a table of four rows of 30 pt measured from the paragraph
    // after them would end at 220, below the body's bottom at 180: it is cut between its
    // rows, 100 pt from the margin on both pages, and the paragraph starts at the top of
    // the second page, beside the last rows (the Word sweep, floating tables, rules 5 to
    // 7).
    let blocks = |style: RunStyleId, count: usize| {
        let mut blocks: Vec<Block> = (0..4).map(|_| words(style, 1)).collect();
        blocks.push(tall(style, count, 60.0, from_text(100.0, 0.0)));
        blocks.push(words(style, 9));
        blocks
    };
    let (pages, report) = body(|style| blocks(style, 4));
    let rows = |page: usize| tables(&pages[page]);
    assert_eq!(
        rows(0),
        [[120.0, 100.0, 180.0, 130.0], [120.0, 130.0, 180.0, 160.0]]
    );
    assert_eq!(
        rows(1),
        [[120.0, 20.0, 180.0, 50.0], [120.0, 50.0, 180.0, 80.0]]
    );
    assert_eq!(
        body_parts(&pages[1]),
        [(20.0, 36.0, 3), (180.0, 36.0, 3), (20.0, 56.0, 3)]
    );
    assert_eq!(body_parts(&pages[0]).len(), 4);
    assert_eq!(pages.len(), 2);
    assert_eq!(report, []);

    // One that ends above it floats: text goes on beside it.
    let (pages, report) = body(|style| blocks(style, 2));
    assert_eq!(pages.len(), 1);
    assert_eq!(tables(&pages[0]).len(), 2);
    assert_eq!(body_parts(&pages[0])[4], (20.0, 116.0, 3));
    assert_eq!(report, []);
}

#[test]
fn the_tables_measured_from_a_paragraph_stay_in_the_text_together() {
    // The second of three does not fit below the paragraph's top, at 100: the first, which
    // does, is laid out in the text before it, in their order. The one measured from the
    // page keeps its place.
    let (pages, report) = body(|style| {
        let mut blocks: Vec<Block> = (0..4).map(|_| words(style, 1)).collect();
        blocks.extend([
            floating(style, (30.0, 20.0), from_text(0.0, 0.0)),
            floating(style, (40.0, 20.0), on_page(200.0, 150.0)),
            floating(style, (50.0, 50.0), from_text(0.0, 40.0)),
            words(style, 1),
        ]);
        blocks
    });
    assert_eq!(
        tables(&pages[0]),
        [[20.0, 100.0, 50.0, 120.0], [20.0, 120.0, 70.0, 170.0],]
    );
    // The paragraph has no room below them: it goes to the next page with its table.
    assert_eq!(tables(&pages[1]), [[200.0, 150.0, 240.0, 170.0]]);
    assert_eq!(body_parts(&pages[1]), [(20.0, 36.0, 1)]);
    assert_eq!(report, [in_the_text(4)]);
}

#[test]
fn a_floating_table_taller_than_the_page_is_cut_or_laid_out_in_the_text() {
    // One 40 pt from the page's edge and from its top, over the margin above the body. In
    // Word 2013's mode it is cut at the foot of the body, and the line after it goes beside
    // the rest. Before, it is as tall as the page at most: else it is cut in the text.
    let laid = |mode, height: f64| {
        body_in(mode, |style| {
            let rows = (0..2).map(|_| row(style, height / 2.0)).collect();
            vec![
                table_of(rows, 30.0, Some(on_page(40.0, 0.0))).into(),
                words(style, 1),
            ]
        })
    };
    for height in [200.0, 202.0] {
        let (pages, report) = laid(CompatMode::Word2013, height);
        let row = height / 2.0;
        assert_eq!(tables(&pages[0]), [[40.0, 0.0, 70.0, row]]);
        assert_eq!(tables(&pages[1]), [[40.0, 20.0, 70.0, 20.0 + row]]);
        assert_eq!(body_parts(&pages[1]), [(70.0, 36.0, 1)]);
        assert_eq!(report, []);
    }
    let (pages, report) = laid(CompatMode::Word2010, 200.0);
    assert_eq!(
        tables(&pages[0]),
        [[35.0, 0.0, 65.0, 100.0], [35.0, 100.0, 65.0, 200.0]]
    );
    assert_eq!(report, []);
    let (pages, report) = laid(CompatMode::Word2010, 202.0);
    assert_eq!(tables(&pages[0]), [[35.0, 20.0, 65.0, 121.0]]);
    assert_eq!(tables(&pages[1]), [[35.0, 20.0, 65.0, 121.0]]);
    assert_eq!(body_parts(&pages[1]), [(20.0, 137.0, 1)]);
    assert_eq!(report, [in_the_text(0)]);
}

#[test]
fn a_cut_floating_table_takes_its_paragraph_to_the_page_it_ends_on() {
    // A table that does not fit whole, whose first row does not fit below two lines, goes
    // to the next page with the paragraph after it.
    let (pages, report) = body(|style| {
        vec![
            words(style, 1),
            words(style, 1),
            table_of(vec![row(style, 150.0)], 60.0, Some(from_text(0.0, 0.0))).into(),
            words(style, 1),
        ]
    });
    assert_eq!(tables(&pages[0]), Vec::<[f64; 4]>::new());
    assert_eq!(tables(&pages[1]), [[20.0, 20.0, 80.0, 170.0]]);
    assert_eq!(body_parts(&pages[1]), [(80.0, 36.0, 1)]);
    assert_eq!(report, []);
}

#[test]
fn a_cut_table_starts_where_the_first_line_of_its_paragraph_goes() {
    // Six rows of 30 pt, 180, in a body of 160. As wide as the text, they leave the line
    // after them no room beside them: they start under the line before them all the same.
    let laid = |lines: usize, rows: usize, width: f64| {
        body(|style| {
            let mut blocks: Vec<Block> = (0..lines).map(|_| words(style, 1)).collect();
            blocks.push(tall(style, rows, width, from_text(0.0, 0.0)));
            blocks.push(words(style, 1));
            blocks
        })
    };
    let ends = |page: &Page| {
        let rows = tables(page);
        (rows.len(), rows.first().map(|row| row[1]))
    };
    let (pages, report) = laid(1, 6, 260.0);
    let found: Vec<_> = pages.iter().map(ends).collect();
    assert_eq!(found, [(4, Some(40.0)), (2, Some(20.0))]);
    assert_eq!(body_parts(&pages[0]), [(20.0, 36.0, 1)]);
    assert_eq!(body_parts(&pages[1]), [(20.0, 96.0, 1)]);
    assert_eq!(report, []);
    // So do those that would fit on the next page.
    let (pages, report) = laid(4, 3, 260.0);
    let found: Vec<_> = pages.iter().map(ends).collect();
    assert_eq!(found, [(2, Some(100.0)), (1, Some(20.0))]);
    assert_eq!(report, []);
    // Eight lines fill the page: the line after the table, and the table, start the next.
    let (pages, report) = laid(8, 6, 60.0);
    let found: Vec<_> = pages.iter().map(ends).collect();
    assert_eq!(found, [(0, None), (5, Some(20.0)), (1, Some(20.0))]);
    assert_eq!(body_parts(&pages[0]).len(), 8);
    assert_eq!(body_parts(&pages[2]), [(80.0, 36.0, 1)]);
    assert_eq!(report, []);
}

#[test]
fn a_cut_table_goes_with_a_line_that_something_else_moves_on() {
    // A table from 100 down to the foot of the page leaves the line after the four lines no
    // room: with its own table, which would pass the foot too, it goes to the next page,
    // where that table fits.
    let (pages, report) = body(|style| {
        let mut blocks = vec![floating(style, (260.0, 80.0), on_page(20.0, 100.0))];
        blocks.extend((0..4).map(|_| words(style, 1)));
        blocks.push(tall(style, 3, 60.0, from_text(0.0, 0.0)));
        blocks.push(words(style, 1));
        blocks
    });
    assert_eq!(tables(&pages[0]), [[20.0, 100.0, 280.0, 180.0]]);
    assert_eq!(tables(&pages[1]).len(), 3);
    assert_eq!(body_parts(&pages[1]), [(80.0, 36.0, 1)]);
    assert_eq!(report, []);
    // Two lines kept together that the foot of the page has room for one of: the same.
    let (pages, _) = body(|style| {
        let mut blocks: Vec<Block> = (0..7).map(|_| words(style, 1)).collect();
        blocks.push(tall(style, 3, 60.0, from_text(0.0, 0.0)));
        let props = spaced(0.0, 0.0).with_keep_lines(true);
        blocks.push(text(style, &["AAAA"; 12].join(" "), props));
        blocks
    });
    assert_eq!(tables(&pages[0]), Vec::<[f64; 4]>::new());
    assert_eq!(tables(&pages[1]).len(), 3);
}

#[test]
fn text_above_a_cut_table_that_it_runs_over_is_reported() {
    // Four rows from 60 down the page, over the third line and those after it.
    let report = |y: f64| {
        body(|style| {
            let mut blocks: Vec<Block> = (0..5).map(|_| words(style, 1)).collect();
            blocks.push(tall(style, 5, 60.0, on_page(30.0, y)));
            blocks.push(words(style, 1));
            blocks
        })
        .1
    };
    assert_eq!(
        report(60.0),
        [("sections[0].blocks[5]".to_owned(), ABOVE.to_owned())]
    );
    assert_eq!(report(120.0), []);
}

#[test]
fn a_heading_kept_with_the_paragraph_of_a_cut_table_goes_where_that_starts() {
    // The heading ends the page at 180, and the first line after it starts the next: the
    // heading goes there with it, and the table starts under it.
    let laid = |lines: usize, rows: usize, height: f64| {
        body(|style| {
            let mut blocks: Vec<Block> = (0..lines).map(|_| words(style, 1)).collect();
            blocks.push(text(
                style,
                "AAAA AAAA",
                spaced(0.0, 0.0).with_keep_next(true),
            ));
            let rows = (0..rows).map(|_| row(style, height)).collect();
            blocks.push(table_of(rows, 60.0, Some(from_text(0.0, 0.0))).into());
            blocks.push(words(style, 1));
            blocks
        })
    };
    let (pages, report) = laid(7, 6, 30.0);
    assert_eq!(body_parts(&pages[0]).len(), 7);
    assert_eq!(body_parts(&pages[1]), [(20.0, 36.0, 2)]);
    assert_eq!(tables(&pages[1])[0], [20.0, 40.0, 80.0, 70.0]);
    let rows: usize = pages.iter().map(|page| tables(page).len()).sum();
    assert_eq!((rows, report), (6, vec![]));
    // One that the page has room for the first line after stays, though no row fits below it.
    let (pages, report) = laid(6, 1, 50.0);
    assert_eq!(body_parts(&pages[0]).len(), 7);
    assert_eq!(tables(&pages[0]), Vec::<[f64; 4]>::new());
    assert_eq!(tables(&pages[1]), [[20.0, 20.0, 80.0, 70.0]]);
    assert_eq!(body_parts(&pages[1]), [(80.0, 36.0, 1)]);
    assert_eq!(report, []);
}

#[test]
fn a_row_of_a_cut_table_splits_unless_it_may_not() {
    // A table of one cell of ten lines of 20 pt, under two lines: six of them fit.
    let lines = |splits: bool| {
        let (pages, report) = body(|style| {
            let cell = Cell::default().with_blocks((0..10).map(|_| line(style, "T")));
            let row = Row::default().with_cells([cell]).with_cant_split(!splits);
            vec![
                words(style, 1),
                words(style, 1),
                table_of(vec![row], 60.0, Some(from_text(0.0, 0.0))).into(),
                words(style, 1),
            ]
        });
        assert_eq!(report, []);
        let found: Vec<usize> = pages.iter().map(|page| starts(page, "T").len()).collect();
        found
    };
    let split = lines(true);
    assert_eq!((split.len(), split.iter().sum::<usize>()), (2, 10));
    assert!(split[0] >= 6, "{split:?}");
    assert_eq!(lines(false)[0], 0);
}

#[test]
fn a_first_row_that_its_place_leaves_no_room_starts_the_next_page() {
    // A row of 80 pt at 110 on a page with nothing else, whose body ends at 180.
    let (pages, _) = body(|style| {
        let rows = vec![row(style, 80.0)];
        vec![
            table_of(rows, 60.0, Some(on_page(30.0, 110.0))).into(),
            words(style, 1),
        ]
    });
    assert_eq!(tables(&pages[0]), Vec::<[f64; 4]>::new());
    assert_eq!(tables(&pages[1]), [[30.0, 20.0, 90.0, 100.0]]);
}

#[test]
fn the_paragraph_of_a_cut_table_drops_its_space_above_at_the_top_of_the_page() {
    let (pages, _) = body(|style| {
        vec![
            tall(style, 6, 60.0, from_text(0.0, 0.0)),
            text(style, "AAAA", spaced(12.0, 0.0)),
        ]
    });
    assert_eq!(body_parts(&pages[1]), [(80.0, 36.0, 1)]);
}

#[test]
fn footnotes_beside_the_last_rows_of_a_cut_table_stand_below_them_on_the_page() {
    // Five rows of 30 pt are on the first page, the others end at 20 + 30 for each on the
    // second; a note of twelve lines, in the paragraph or the table beside them, takes the
    // room below them and goes on on the next page. Where that is too little for it to
    // start, below five rows, its line goes to the next page with it.
    use crate::ir::{Note, NoteKind};
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        for (rows, in_table) in [7, 8, 9, 10]
            .into_iter()
            .flat_map(|n| [(n, false), (n, true)])
        {
            let mut document = document(mode, |_| Vec::new());
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let lines = (0..12).map(|_| line(style, "A"));
            let note = document.add_note(Note::new(NoteKind::Footnote, lines));
            let marked: Block = Paragraph::new(style)
                .with_props(spaced(0.0, 0.0))
                .with_inlines([
                    Inline::text("B", style),
                    Inline::note_reference(note, false, style),
                ])
                .into();
            let mut blocks = vec![tall(style, rows, 60.0, from_text(200.0, 0.0))];
            if in_table {
                blocks.push(line(style, "C"));
                let rows = vec![Row::default().with_cells([Cell::default().with_blocks([marked])])];
                blocks.push(table_of(rows, 60.0, None).into());
                blocks.push(line(style, "C"));
            } else {
                blocks.push(marked);
            }
            document.add_section(Section::new(setup()).with_blocks(blocks));
            let (laid, _) = lay(&document);
            let case = format!("{mode:?} {rows} {in_table}");
            let mut found = 0;
            for page in &laid.pages {
                let end = tables(page).iter().map(|row| row[3]).fold(0.0, f64::max);
                for (_, y) in starts(page, "A") {
                    found += 1;
                    assert!(y > end && y < 180.0, "{case}: a line at {y}, rows to {end}");
                }
            }
            assert_eq!(found, 12, "{case}");
            // The mark is drawn with the text before it.
            let first = |start: char| {
                laid.pages.iter().position(|page| {
                    page.items.iter().any(|item| match item {
                        DisplayItem::Glyphs(run) => {
                            let text = run.clusters.first().map(|c| c.text.as_str());
                            text.is_some_and(|text| text.starts_with(start))
                        }
                        _ => false,
                    })
                })
            };
            let expected = Some(if rows == 10 { 2 } else { 1 });
            assert_eq!((first('B'), first('A')), (expected, expected), "{case}");
        }
    }
}

#[test]
fn a_floating_table_is_not_cut_where_word_was_not_asked() {
    // Two tables of one paragraph, one aligned at the foot of the margins, and one of a
    // paragraph with a page break before it keep their place in the text, or on the page.
    let two = body(|style| {
        vec![
            tall(style, 3, 60.0, from_text(0.0, 100.0)),
            tall(style, 3, 90.0, from_text(100.0, 100.0)),
            words(style, 1),
        ]
    });
    assert_eq!(two.1, [in_the_text(0)]);
    let aligned = body(|style| {
        let position = from(
            (
                HorizontalReference::Page,
                HorizontalPlacement::Offset(Pt(30.0)),
            ),
            (
                VerticalReference::Page,
                VerticalPlacement::Align(AnchorVerticalAlign::Bottom),
            ),
        );
        vec![tall(style, 3, 60.0, position), words(style, 1)]
    });
    assert_eq!((aligned.0.len(), aligned.1), (1, vec![]));
    let broken = body(|style| {
        let props = spaced(0.0, 0.0).with_page_break_before(true);
        vec![
            words(style, 1),
            tall(style, 6, 60.0, from_text(0.0, 0.0)),
            text(style, "AAAA", props),
        ]
    });
    assert_eq!(broken.1, [in_the_text(1)]);
}

#[test]
fn a_floating_table_from_the_page_is_cut_at_the_foot_from_word_2013_on() {
    // Four rows of 30 pt from 110 down the page would end at 230, past the body's bottom at
    // 180 and the page's at 200. Word 2013 keeps two there; earlier modes move the table up
    // to end on the page (`E-table-float-pages` and `-14`, case 05).
    let laid = |mode| {
        body_in(mode, |style| {
            vec![tall(style, 4, 60.0, on_page(30.0, 110.0)), words(style, 1)]
        })
    };
    let (pages, report) = laid(CompatMode::Word2013);
    assert_eq!(
        tables(&pages[0]),
        [[30.0, 110.0, 90.0, 140.0], [30.0, 140.0, 90.0, 170.0]]
    );
    assert_eq!(
        tables(&pages[1]),
        [[30.0, 20.0, 90.0, 50.0], [30.0, 50.0, 90.0, 80.0]]
    );
    assert_eq!(body_parts(&pages[0]), []);
    assert_eq!(body_parts(&pages[1]).len(), 1);
    assert_eq!(report, []);
    let (pages, _) = laid(CompatMode::Word2010);
    assert_eq!(pages.len(), 1);
}

#[test]
fn a_floating_table_of_the_body_without_a_paragraph_of_its_own_is_in_the_text() {
    // At the end of a section, whatever the next one starts with; before a table of the
    // text; and one with the reference of a footnote. Each is where its place in the text
    // is, at the left margin.
    use crate::ir::{Note, NoteKind};
    let position = || on_page(200.0, 150.0);
    let ends = document(CompatMode::Word2013, |style| {
        let section = || Section::new(setup());
        vec![
            section().with_blocks([
                words(style, 1),
                floating(style, (50.0, 20.0), position()),
                table_of(vec![row(style, 20.0)], 60.0, None).into(),
                floating(style, (70.0, 20.0), position()),
            ]),
            section().with_blocks([words(style, 1)]),
        ]
    });
    let (laid, report) = lay(&ends);
    assert_eq!(
        tables(&laid.pages[0]),
        [
            [20.0, 40.0, 70.0, 60.0],
            [20.0, 60.0, 80.0, 80.0],
            [20.0, 80.0, 90.0, 100.0],
        ]
    );
    assert_eq!(messages(&report), [in_the_text(1)]);

    let mut noted = document(CompatMode::Word2013, |_| Vec::new());
    let style = noted.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let note = noted.add_note(Note::new(NoteKind::Footnote, [line(style, "A")]));
    let reference: Block = Paragraph::new(style)
        .with_props(spaced(0.0, 0.0))
        .with_inlines([Inline::note_reference(note, false, style)])
        .into();
    let row = Row::default().with_cells([Cell::default().with_blocks([reference])]);
    noted.add_section(Section::new(setup()).with_blocks([
        table_of(vec![row], 50.0, Some(position())).into(),
        words(style, 1),
    ]));
    let (laid, report) = lay(&noted);
    assert_eq!(tables(&laid.pages[0]), [[20.0, 20.0, 70.0, 40.0]]);
    assert_eq!(messages(&report), [in_the_text(0)]);
}

#[test]
fn a_floating_table_in_a_cell_is_laid_out_in_the_cell_and_reported() {
    // With a paragraph after it in the cell: of a table of the text and of one that floats.
    for outer in [None, Some(on_page(20.0, 20.0))] {
        let (pages, report) = body(|style| {
            let inner = floating(style, (50.0, 20.0), on_page(200.0, 150.0));
            let cell = Cell::default().with_blocks([inner, line(style, "A")]);
            let rows = vec![Row::default().with_cells([cell])];
            vec![table_of(rows, 100.0, outer).into(), words(style, 1)]
        });
        let boxes = tables(&pages[0]);
        let nested: Vec<_> = boxes.iter().filter(|table| table[0] > 20.0).collect();
        assert_eq!(nested, [&[25.0, 20.0, 75.0, 40.0]], "{boxes:?}");
        assert_eq!(starts(&pages[0], "A"), [(25.0, 56.0)]);
        assert_eq!(
            report,
            [(
                "sections[0].blocks[0].rows[0].cells[0].blocks[0]".to_owned(),
                IN_THE_TEXT.to_owned()
            )]
        );
    }
}

#[test]
fn paragraphs_around_a_floating_table_in_the_body_are_neighbours() {
    // A table in the page's margin, beside no line, changes nothing: the space between them is the larger of
    // theirs, or none for paragraphs of one style that say so, they share one box, the
    // first of the document keeps its space above, and one kept with the next does not
    // stay behind it.
    let border = Some(Border::default().with_width(Pt(1.0)));
    let boxed = ParagraphBorders::default()
        .with_top(border)
        .with_bottom(border)
        .with_start(border)
        .with_end(border);
    let laid = |mode: CompatMode, table: bool, props: [ParagraphProps; 2]| {
        let [first, second] = props;
        let document = document(mode, |style| {
            let float = || floating(style, (15.0, 20.0), on_page(0.0, 180.0));
            let mut blocks = Vec::new();
            if table {
                blocks.push(float());
            }
            blocks.push(text(style, &["AAAA"; 45].join(" "), first));
            if table {
                blocks.push(float());
            }
            blocks.push(text(style, &["AAAA"; 27].join(" "), second));
            vec![Section::new(setup()).with_blocks(blocks)]
        });
        let (laid, report) = lay(&document);
        assert_eq!(messages(&report), []);
        let count: usize = laid.pages.iter().map(|page| tables(page).len()).sum();
        assert_eq!(count, if table { 2 } else { 0 });
        let others = |page: &Page| -> Vec<DisplayItem> {
            page.items
                .iter()
                .filter(|item| match item {
                    DisplayItem::Rect { color, .. } => *color != shade(),
                    DisplayItem::Glyphs(run) => run.clusters.iter().all(|c| c.text != "T"),
                    _ => true,
                })
                .cloned()
                .collect()
        };
        laid.pages.iter().map(others).collect::<Vec<_>>()
    };
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        for props in [
            [spaced(12.0, 6.0), spaced(10.0, 0.0)],
            [
                spaced(0.0, 6.0).with_contextual_spacing(true),
                spaced(10.0, 0.0).with_contextual_spacing(true),
            ],
            [
                spaced(0.0, 6.0).with_borders(boxed),
                spaced(10.0, 0.0).with_borders(boxed),
            ],
            [
                spaced(0.0, 0.0).with_keep_next(true),
                spaced(0.0, 0.0).with_keep_lines(true),
            ],
            [
                spaced(0.0, 0.0).with_keep_next(true).with_keep_lines(true),
                spaced(0.0, 0.0).with_keep_lines(true),
            ],
        ] {
            assert_eq!(
                laid(mode, true, props.clone()),
                laid(mode, false, props.clone()),
                "{mode:?} {props:?}"
            );
        }
    }
}

#[test]
fn a_page_field_in_a_floating_table_of_the_body_shows_the_page_it_is_on() {
    // The paragraph starts on page 1's last line, but keeps its lines together on page 2.
    let (pages, report) = body(|style| {
        let number: Block = Paragraph::new(style)
            .with_props(spaced(0.0, 0.0))
            .with_inlines([Inline::Field(Field::new(FieldKind::Page, style))])
            .into();
        let row = Row::default().with_cells([Cell::default().with_blocks([number])]);
        let mut blocks: Vec<Block> = (0..7).map(|_| words(style, 1)).collect();
        blocks.push(table_of(vec![row], 50.0, Some(on_page(200.0, 100.0))).into());
        blocks.push(text(
            style,
            &["AAAA"; 27].join(" "),
            spaced(0.0, 0.0).with_keep_lines(true),
        ));
        blocks
    });
    assert_eq!(pages.len(), 2);
    assert_eq!(
        starts(&pages[0], "2").len() + starts(&pages[0], "1").len(),
        0
    );
    assert_eq!(starts(&pages[1], "2"), [(205.0, 116.0)]);
    assert_eq!(report, []);
}

#[test]
fn a_table_of_the_text_starts_below_a_floating_table_it_would_run_into() {
    // `contract-usds-agile-task-order`: a floating table 1 twip below the top of a
    // paragraph of one line, and a table of the text after that. It starts where the
    // floating one ends with its distance to the text, at 75, or beside it where they
    // are apart.
    let laid_beside = |x: f64, width: f64, floating_width: f64| {
        let (pages, report) = body(|style| {
            let below = Insets::default().with_bottom(Pt(5.0));
            vec![
                floating(
                    style,
                    (floating_width, 50.0),
                    from_text(x, 0.0).with_distances(below),
                ),
                words(style, 1),
                table_of(vec![row(style, 20.0), row(style, 20.0)], width, None).into(),
                words(style, 1),
            ]
        });
        assert_eq!(report, []);
        let parts = body_parts(&pages[0]);
        let last = parts.last().map(|part| part.1);
        (tables(&pages[0])[1..].to_vec(), last)
    };
    let laid = |x: f64, width: f64| laid_beside(x, width, 100.0);
    assert_eq!(
        laid(160.0, 170.0),
        (
            vec![[20.0, 75.0, 190.0, 95.0], [20.0, 95.0, 190.0, 115.0]],
            Some(131.0)
        )
    );
    assert_eq!(
        laid(160.0, 160.0),
        (
            vec![[20.0, 40.0, 180.0, 60.0], [20.0, 60.0, 180.0, 80.0]],
            Some(96.0)
        )
    );
    // One at its left, ending where it starts.
    assert_eq!(
        laid_beside(-20.0, 160.0, 20.0),
        (
            vec![[20.0, 40.0, 180.0, 60.0], [20.0, 60.0, 180.0, 80.0]],
            Some(96.0)
        )
    );
}

#[test]
fn a_table_of_the_text_that_a_floating_table_leaves_no_room_starts_the_next_page() {
    // The floating table ends at 170, 10 pt above the body's bottom: the table of the text,
    // whose first row takes 20, starts the next page, at its top.
    let (pages, report) = body(|style| {
        vec![
            floating(style, (100.0, 150.0), from_text(160.0, 0.0)),
            words(style, 1),
            table_of(vec![row(style, 20.0)], 200.0, None).into(),
        ]
    });
    assert_eq!(tables(&pages[0]), [[180.0, 20.0, 280.0, 170.0]]);
    assert_eq!(tables(&pages[1]), [[20.0, 20.0, 220.0, 40.0]]);
    assert_eq!(report, []);
}

#[test]
fn a_table_of_the_text_that_runs_into_a_floating_table_further_down_is_reported() {
    // The floating table is from 100 to 130, and the table of the text starts at 40: its
    // rows from 100 on run over it. One that ends above it is not reported.
    let laid = |rows: usize| {
        body(|style| {
            let rows = (0..rows).map(|_| row(style, 20.0)).collect();
            vec![
                floating(style, (100.0, 30.0), on_page(20.0, 100.0)),
                words(style, 1),
                table_of(rows, 50.0, None).into(),
            ]
        })
    };
    let (pages, report) = laid(4);
    assert_eq!(tables(&pages[0])[4], [20.0, 100.0, 70.0, 120.0]);
    let [(location, message)] = &report[..] else {
        panic!("{report:?}");
    };
    assert_eq!(location, "sections[0].blocks[2]");
    assert!(message.starts_with("tables do not wrap around floating objects yet"));
    assert_eq!(laid(3).1, []);
}

#[test]
fn a_line_goes_below_a_floating_table_as_tall_as_the_body_or_over_a_taller_one() {
    // As around a picture (`wrap_tests`): on the page that draws the table, the first line
    // of its paragraph goes below it, past the body's bottom, while it ends on the page,
    // else it stays where it was, over the table, which is reported. The lines after it go
    // to the next page. In Word 2010's mode, which does not cut such a table.
    let laid = |height: f64| {
        let (pages, report) = body_in(CompatMode::Word2010, |style| {
            vec![
                // The grid ends a cell margin left of its position.
                floating(style, (260.0, height), on_page(25.0, 20.0)),
                words(style, 1),
                words(style, 1),
            ]
        });
        assert_eq!(pages.len(), 2);
        assert_eq!(tables(&pages[0]), [[20.0, 20.0, 280.0, 20.0 + height]]);
        assert_eq!(body_parts(&pages[1]), [(20.0, 36.0, 1)]);
        (body_parts(&pages[0]), report)
    };
    assert_eq!(laid(160.0), (vec![(20.0, 196.0, 1)], Vec::new()));
    let (parts, report) = laid(175.0);
    assert_eq!(parts, [(20.0, 36.0, 1)]);
    let [(_, message)] = &report[..] else {
        panic!("{report:?}");
    };
    assert!(message.contains("runs over or under it"), "{message}");
}

#[test]
fn a_page_draws_every_floating_table_and_goes_around_the_first_of_them() {
    // Thousands of tables of one paragraph are each laid out and drawn once; its text goes
    // around as many as around pictures, and the rest is reported.
    let document = document(CompatMode::Word2013, |style| {
        let mut blocks: Vec<Block> = (0..3000)
            .map(|_| floating(style, (10.0, 10.0), on_page(20.0, 100.0)))
            .collect();
        blocks.push(floating(style, (100.0, 20.0), on_page(20.0, 20.0)));
        blocks.push(words(style, 1));
        vec![Section::new(setup()).with_blocks(blocks)]
    });
    let (laid, report) = lay(&document);
    let [page] = &laid.pages[..] else {
        panic!("{} pages", laid.pages.len());
    };
    assert_eq!(tables(page).len(), 3001);
    assert_eq!(page.exclusions.len(), crate::wrap::MAX_EXCLUSIONS);
    assert_eq!(body_parts(page)[0], (20.0, 36.0, 1));
    assert!(report.entries().iter().any(|entry| {
        entry.kind() == ReportKind::Overflow
            && entry
                .message()
                .starts_with("text wraps around the first 32")
    }));
}

#[test]
fn the_tables_of_a_paragraph_go_to_the_text_at_once() {
    // The second table fits where the paragraph is first placed, but the first, taller than
    // the page, goes to the text and would leave it no room: both do then, and no row of
    // either is drawn twice.
    let (pages, report) = body(|style| {
        vec![
            table_of(
                (0..7).map(|_| row(style, 30.0)).collect(),
                30.0,
                Some(on_page(40.0, 0.0)),
            )
            .into(),
            floating(style, (50.0, 110.0), from_text(0.0, 0.0)),
            words(style, 1),
        ]
    });
    // Five rows, the bottom at 170; two to 80 and the second table does not go below.
    let widths = |page: usize| -> Vec<f64> {
        tables(&pages[page])
            .iter()
            .map(|[left, _, right, _]| right - left)
            .collect()
    };
    assert_eq!(widths(0), [30.0; 5]);
    assert_eq!(widths(1), [30.0; 2]);
    assert_eq!(widths(2), [50.0]);
    assert_eq!(body_parts(&pages[2]), [(20.0, 20.0 + 110.0 + 16.0, 1)]);
    assert_eq!(pages.len(), 3);
    assert_eq!(report, [in_the_text(0)]);
}

#[test]
fn before_word_2013_text_goes_around_a_floating_table_s_edges_not_its_position() {
    // `form-gsa-reseller-form` (Word 2007's mode): the text of the first cell is at the
    // position, 5 pt inside the table's edge, from 120 to 180, and text keeps clear of the
    // edges.
    let document = document(CompatMode::Word2007, |style| {
        vec![Section::new(setup()).with_blocks([
            floating(style, (60.0, 20.0), on_page(125.0, 20.0)),
            words(style, 6),
        ])]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(tables(page), [[120.0, 20.0, 180.0, 40.0]]);
    assert_eq!(page.exclusions.len(), 1);
    let exclusion = &page.exclusions[0];
    assert_eq!((exclusion.left, exclusion.right), (120.0, 180.0));
    assert_eq!(body_parts(page), [(20.0, 36.0, 3), (180.0, 36.0, 3)]);
}

#[test]
fn a_table_in_the_text_is_not_laid_out_again_for_one_that_grows() {
    // On page 9 the first table is as tall as the page, 200 pt, and floats; the second,
    // measured from the paragraph, goes to the text and takes the paragraph to page 10,
    // where the number in the first takes two lines and the table 220 pt. It floats there
    // all the same: the second is on pages already, and stays drawn once.
    use crate::ir::PageNumbering;
    let document = document(CompatMode::Word2013, |style| {
        let number: Block = Paragraph::new(style)
            .with_props(spaced(0.0, 0.0))
            .with_inlines([Inline::Field(Field::new(FieldKind::Page, style))])
            .into();
        let mut rows = vec![Row::default().with_cells([Cell::default().with_blocks([number])])];
        rows.extend((0..9).map(|_| row(style, 20.0)));
        vec![
            Section::new(setup())
                .with_page_numbering(PageNumbering::default().with_start(Some(9)))
                .with_blocks([
                    table_of(rows, 18.0, Some(on_page(280.0, 0.0))).into(),
                    tall(style, 7, 30.0, from_text(0.0, 0.0)),
                    words(style, 1),
                ]),
        ]
    });
    let (laid, _) = lay(&document);
    let count = |width: f64| -> Vec<usize> {
        let wide = |[left, _, right, _]: &[f64; 4]| (right - left - width).abs() < 1e-9;
        laid.pages
            .iter()
            .map(|page| tables(page).iter().filter(|table| wide(table)).count())
            .collect()
    };
    assert_eq!(count(30.0), [5, 2]);
    assert_eq!(count(18.0), [0, 10]);
    let bottoms = tables(&laid.pages[1]).into_iter().map(|table| table[3]);
    assert_eq!(bottoms.fold(0.0, f64::max), 220.0);
}

#[test]
fn a_paragraph_kept_with_a_floating_table_left_in_the_text_moves_with_it() {
    // The seventh line, from 140 to 160, is kept with the next: the table after it, which
    // would end below the body, is laid out in the text, its first row does not fit below
    // the line, and both go to the next page. So they do past a table that floats, and
    // where the paragraph of the tables starts a page of its own, after the table. A
    // section that starts between them ends the chain.
    let laid = |before: bool, section: bool| {
        let document = document(CompatMode::Word2013, |style| {
            let mut first: Vec<Block> = (0..6).map(|_| words(style, 1)).collect();
            first.push(text(style, "AA", spaced(0.0, 0.0).with_keep_next(true)));
            let second = vec![
                floating(style, (15.0, 20.0), on_page(0.0, 180.0)),
                tall(style, 6, 30.0, from_text(0.0, 0.0)),
                text(
                    style,
                    "AAA",
                    spaced(0.0, 0.0).with_page_break_before(before),
                ),
            ];
            if section {
                return vec![
                    Section::new(setup()).with_blocks(first),
                    Section::new(setup())
                        .with_start(crate::ir::SectionStart::Continuous)
                        .with_blocks(second),
                ];
            }
            first.extend(second);
            vec![Section::new(setup()).with_blocks(first)]
        });
        let (laid, _) = lay(&document);
        let kept: Vec<usize> = laid.pages.iter().map(|p| starts(p, "AA").len()).collect();
        let rows: Vec<usize> = laid
            .pages
            .iter()
            .map(|page| tables(page).iter().filter(|table| table[0] > 0.0).count())
            .collect();
        (kept, rows)
    };
    // Four rows below the line on the second page, two on the third.
    assert_eq!(laid(false, false), (vec![0, 1, 0], vec![0, 4, 2]));
    assert_eq!(laid(true, false), (vec![0, 1, 0, 0], vec![0, 4, 2, 0]));
    assert_eq!(laid(false, true), (vec![1, 0, 0], vec![0, 5, 1]));
}

#[test]
fn a_floating_table_left_in_the_text_comes_before_the_page_its_paragraph_starts() {
    // The paragraph has a page break before it, and its table is taller than the body: it
    // is laid out where it stands in the text, before the break, on the page above.
    let (pages, report) = body(|style| {
        vec![
            words(style, 1),
            tall(style, 6, 30.0, from_text(0.0, 0.0)),
            text(style, "AAAA", spaced(0.0, 0.0).with_page_break_before(true)),
        ]
    });
    let rows: Vec<usize> = pages.iter().map(|page| tables(page).len()).collect();
    assert_eq!(rows, [4, 2, 0]);
    assert_eq!(body_parts(&pages[2]), [(20.0, 36.0, 1)]);
    assert_eq!(report, [in_the_text(1)]);
}

#[test]
fn the_last_lines_of_a_kept_paragraph_leave_its_floating_table_behind() {
    // Four lines of three words beside a table, from 100 to 180: the last two, kept with
    // the line after them, go on to the next page, where nothing stands beside them and
    // they are one line of six words. So they do before a table of the text.
    for before_table in [false, true] {
        let document = document(CompatMode::Word2013, |style| {
            let kept = spaced(0.0, 0.0)
                .with_keep_next(true)
                .with_widow_control(true);
            let mut blocks: Vec<Block> = (0..4).map(|_| words(style, 1)).collect();
            blocks.push(floating(style, (160.0, 80.0), from_text(100.0, 0.0)));
            blocks.push(text(style, &["AAAA"; 12].join(" "), kept));
            blocks.push(if before_table {
                table_of(vec![row(style, 20.0)], 50.0, None).into()
            } else {
                words(style, 1)
            });
            vec![Section::new(setup()).with_blocks(blocks)]
        });
        let (laid, _) = lay(&document);
        assert_eq!(
            body_parts(&laid.pages[0])[4..],
            [(20.0, 116.0, 3), (20.0, 136.0, 3)]
        );
        assert_eq!(body_parts(&laid.pages[1])[0], (20.0, 36.0, 6));
        assert_eq!(tables(&laid.pages[0]).len(), 1);
        assert_eq!(tables(&laid.pages[1]).len(), usize::from(before_table));
        // Four paragraphs of a line, the table's none, and three lines, not four.
        assert_eq!(laid.lines, [1, 1, 1, 1, 0, 3, 1]);
    }
}

#[test]
fn floating_tables_of_no_size_and_far_places_leave_every_line_on_the_page() {
    // No width, no rows, places and distances far past the page: every number stays finite
    // and the text is laid out once.
    let far = 1e7;
    let distant = from_text(-far, -far).with_distances(
        Insets::default()
            .with_left(Pt(far))
            .with_right(Pt(far))
            .with_top(Pt(far))
            .with_bottom(Pt(far)),
    );
    for mode in [CompatMode::Word2007, CompatMode::Word2013] {
        let document = document(mode, |style| {
            vec![Section::new(setup()).with_blocks([
                floating(style, (0.0, 0.0), from_text(0.0, 0.0)),
                floating(style, (0.0, 20.0), on_page(100.0, 20.0)),
                table_of(Vec::new(), 40.0, Some(on_page(100.0, 20.0))).into(),
                floating(style, (30.0, 20.0), on_page(far, far)),
                floating(style, (30.0, 20.0), distant),
                words(style, 40),
            ])]
        });
        let (laid, _) = lay(&document);
        let words: usize = laid
            .pages
            .iter()
            .flat_map(body_parts)
            .map(|(_, _, words)| words)
            .sum();
        assert_eq!(words, 40, "{mode:?}");
        for page in &laid.pages {
            assert!(tables(page).iter().flatten().all(|edge| edge.is_finite()));
            for (left, baseline, _) in body_parts(page) {
                assert!((20.0..280.0).contains(&left), "{mode:?}: {left}");
                assert!((20.0..200.0).contains(&baseline), "{mode:?}: {baseline}");
            }
        }
    }
}

#[test]
fn floating_tables_of_a_header_that_may_not_overlap_and_do_are_reported() {
    // `contract-usds-agile-task-order` and `report-gsa-csp-capabilities` have tables with
    // `w:tblOverlap` of `never`. The first table is from 100 to 150 across and from 60 to
    // 80 down; the second starts where `at` says, in the same paragraph's tables or in those
    // of the next paragraph. Those of the body are moved apart, those of a header are not.
    let alone = |position: TablePosition, may: bool| position.with_allow_overlap(may);
    let blocks = |style, at: (f64, f64), (first, second): (bool, bool), apart: bool| {
        let mut blocks = vec![floating(
            style,
            (50.0, 20.0),
            alone(on_page(100.0, 60.0), first),
        )];
        if apart {
            blocks.push(line(style, "A"));
        }
        blocks.push(floating(
            style,
            (50.0, 20.0),
            alone(on_page(at.0, at.1), second),
        ));
        blocks.push(line(style, "A"));
        blocks
    };
    let reports = |at, may, apart| {
        let has = |report: &[(String, String)]| report.iter().any(|(_, m)| m == NOT_APART);
        let (pages, in_body) = body(|style| blocks(style, at, may, apart));
        assert_eq!(tables(&pages[0]).len(), 2);
        assert!(!has(&in_body), "{at:?} {may:?} {apart}");
        let (_, in_header) =
            header_page(CompatMode::Word2013, |style| blocks(style, at, may, apart));
        has(&in_header)
    };
    for apart in [false, true] {
        assert!(reports((120.0, 70.0), (false, true), apart));
        assert!(reports((120.0, 70.0), (true, false), apart));
        assert!(!reports((120.0, 70.0), (true, true), apart));
        // Beside it and under it, edge to edge.
        assert!(!reports((150.0, 70.0), (false, false), apart));
        assert!(!reports((50.0, 70.0), (false, false), apart));
        assert!(!reports((120.0, 80.0), (false, false), apart));
        assert!(!reports((120.0, 40.0), (false, false), apart));
    }
}

#[test]
fn a_table_that_may_not_overlap_the_one_before_it_moves_right_or_under_it() {
    // The Word sweep's floating tables, rules 2 to 4. The first table is from 50 to 100
    // across and 60 to 80 down, in a column from 20 to 280; the second, 50 wide, has 5 of
    // distance left of its text and the first 3 right of it.
    let places = |at: (f64, f64), may: (bool, bool), wide: f64| {
        let [parted, together] = [true, false].map(|parted| {
            let (pages, _) = body(|style| {
                let first = on_page(50.0, 60.0)
                    .with_allow_overlap(may.0)
                    .with_distances(Insets::default().with_right(Pt(3.0)));
                let second = on_page(at.0, at.1)
                    .with_allow_overlap(may.1)
                    .with_distances(Insets::default().with_left(Pt(5.0)));
                let mut blocks = vec![floating(style, (50.0, 20.0), first)];
                if parted {
                    blocks.push(line(style, ""));
                }
                blocks.push(floating(style, (wide, 20.0), second));
                blocks.push(line(style, "A"));
                blocks
            });
            let second = tables(&pages[0])[1];
            [second[0], second[1]]
        });
        assert_eq!(parted, together, "{at:?} {may:?} {wide}");
        together
    };
    for may in [(false, true), (true, false), (false, false)] {
        // It overlaps: it goes right of the first, at its own height.
        assert_eq!(places((60.0, 70.0), may, 50.0), [108.0, 70.0]);
        // As it does when only the distances meet: 3 and 5 are between the two.
        assert_eq!(places((104.0, 70.0), may, 50.0), [108.0, 70.0]);
        // No room in the column right of the first: under it, at the column's edge.
        assert_eq!(places((60.0, 70.0), may, 200.0), [25.0, 80.0]);
        // Under it edge to edge, or past the distances, it stays.
        assert_eq!(places((60.0, 80.0), may, 50.0), [60.0, 80.0]);
        assert_eq!(places((108.0, 70.0), may, 50.0), [108.0, 70.0]);
    }
    assert_eq!(places((60.0, 70.0), (true, true), 50.0), [60.0, 70.0]);
}

#[test]
fn tables_that_only_touch_do_not_overlap_whatever_text_keeps_from_them() {
    // Two tables edge to edge at 100 that give no distances, from which text stays 0.5 pt.
    let alone = |x: f64| {
        on_page(x, 60.0)
            .with_allow_overlap(false)
            .with_text_gap(Pt(0.5))
    };
    let (pages, _) = body(|style| {
        vec![
            floating(style, (50.0, 20.0), alone(50.0)),
            floating(style, (50.0, 20.0), alone(100.0)),
            words(style, 20),
        ]
    });
    let found: Vec<[f64; 2]> = tables(&pages[0]).iter().map(|at| [at[0], at[1]]).collect();
    assert_eq!(found, [[50.0, 60.0], [100.0, 60.0]]);
    assert!(body_parts(&pages[0]).iter().any(|part| part.0 == 150.5));
}

#[test]
fn floating_tables_of_one_position_with_no_paragraph_between_them_stand_one_under_another() {
    // The Word sweep's floating tables, rule 1.
    let (pages, _) = body(|style| {
        vec![
            floating(style, (50.0, 20.0), on_page(100.0, 60.0)),
            floating(style, (50.0, 10.0), on_page(100.0, 60.0)),
            floating(style, (50.0, 10.0), on_page(100.0, 60.0)),
            line(style, "A"),
        ]
    });
    let found: Vec<[f64; 2]> = tables(&pages[0])
        .iter()
        .map(|table| [table[0], table[1]])
        .collect();
    assert_eq!(found, [[100.0, 60.0], [100.0, 80.0], [100.0, 90.0]]);
}

#[test]
fn text_of_the_body_over_a_floating_table_of_a_header_is_reported() {
    // The header's line is from 10 to 30 and the body's, under it, from 30 to 50: a table of
    // the header from 30 on is over the second only, and over nothing from 50 on or in the
    // margins, left of 20 and right of 280.
    let reports = |(x, y): (f64, f64), distances: Insets| {
        header_page(CompatMode::Word2013, |style| {
            let position = on_page(x, y).with_distances(distances);
            vec![floating(style, (20.0, 10.0), position), line(style, "A")]
        })
        .1
    };
    let none = Insets::default();
    let at = "sections[0].headers.primary[0]".to_owned();
    assert_eq!(
        reports((100.0, 30.0), none),
        [(at.clone(), NOT_AROUND.to_owned())]
    );
    assert_eq!(reports((100.0, 50.0), none), []);
    assert_eq!(
        reports((100.0, 52.0), none.with_top(Pt(5.0))),
        [(at, NOT_AROUND.to_owned())]
    );
    assert_eq!(reports((0.0, 32.0), none), []);
    assert_eq!(reports((280.0, 32.0), none), []);
    // One of a footer, over the body's line, from 20 to 40 without a header.
    let footer = |y: f64| {
        let document = document(CompatMode::Word2013, |style| {
            let footer = [
                floating(style, (20.0, 10.0), on_page(100.0, y)),
                line(style, "A"),
            ];
            vec![
                Section::new(setup())
                    .with_footers(HeaderFooterSet::default().with_primary(footer))
                    .with_blocks([line(style, "B")]),
            ]
        });
        messages(&lay(&document).1)
    };
    assert_eq!(
        footer(25.0),
        [(
            "sections[0].footers.primary[0]".to_owned(),
            NOT_AROUND.to_owned()
        )]
    );
    assert_eq!(footer(100.0), []);
}

#[test]
fn footnotes_over_a_floating_table_are_reported() {
    // One line of a note, at the bottom of the body, from 160 to 180.
    use crate::ir::{Note, NoteKind};
    let report = |table: Option<f64>, header: Option<f64>| {
        let mut document = document(CompatMode::Word2013, |_| Vec::new());
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let note = document.add_note(Note::new(NoteKind::Footnote, [line(style, "A")]));
        let at = |y: f64| floating(style, (50.0, 20.0), on_page(100.0, y));
        let mut blocks: Vec<Block> = table.map(at).into_iter().collect();
        blocks.push(
            Paragraph::new(style)
                .with_props(spaced(0.0, 0.0))
                .with_inlines([
                    Inline::text("B", style),
                    Inline::note_reference(note, false, style),
                ])
                .into(),
        );
        let mut frame: Vec<Block> = header.map(at).into_iter().collect();
        frame.push(Paragraph::new(style).with_props(spaced(0.0, 0.0)).into());
        document.add_section(
            Section::new(setup())
                .with_headers(HeaderFooterSet::default().with_primary(frame))
                .with_blocks(blocks),
        );
        let (laid, report) = lay(&document);
        assert_eq!(starts(&laid.pages[0], "A").len(), 1);
        messages(&report)
    };
    assert_eq!(report(None, None), []);
    assert_eq!(report(Some(120.0), None), []);
    assert_eq!(
        report(Some(150.0), None),
        [("notes[0]".to_owned(), NOTE_OVER.to_owned())]
    );
    assert_eq!(report(None, Some(120.0)), []);
    assert_eq!(
        report(None, Some(150.0)),
        [(
            "sections[0].headers.primary[0]".to_owned(),
            NOT_AROUND.to_owned()
        )]
    );
}

#[test]
fn a_table_that_started_below_a_floating_table_starts_at_the_top_of_later_pages() {
    // The floating table is from 20 to 120, beside the paragraph's line, and the table of the
    // text, too wide to stand beside it, starts at 120: its row of twelve lines is cut, and
    // goes on at the top of the next page.
    let (pages, _) = body(|style| {
        let lines: Vec<Block> = (0..12).map(|_| line(style, "T")).collect();
        let cut = Row::default().with_cells([Cell::default().with_blocks(lines)]);
        vec![
            floating(style, (100.0, 100.0), from_text(160.0, 0.0)),
            words(style, 1),
            table_of(vec![cut], 200.0, None).into(),
        ]
    });
    assert_eq!(tables(&pages[0])[1][1], 120.0);
    assert_eq!(tables(&pages[1])[0][1], 20.0);
}

#[test]
fn a_floating_table_below_a_last_line_of_multiple_spacing_is_laid_out_in_the_text() {
    // Seven lines end at 160. The line of triple spacing after them fits, since the room
    // below its text may pass the body's bottom at 180, and so the table measured from it,
    // which would end at 200, is laid out in the text.
    let (pages, report) = body(|style| {
        let mut blocks: Vec<Block> = (0..7).map(|_| words(style, 1)).collect();
        let rows = (0..2).map(|_| row(style, 20.0)).collect();
        blocks.push(table_of(rows, 60.0, Some(from_text(0.0, 0.0))).into());
        let triple = ParagraphProps::default()
            .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(3.0)));
        blocks.push(text(style, "AAAA", triple));
        blocks
    });
    let boxes: Vec<[f64; 4]> = pages.iter().flat_map(tables).collect();
    assert_eq!(boxes.len(), 2);
    assert!(boxes.iter().all(|at| at[3] <= 180.0), "{boxes:?}");
    assert_eq!(report, []);
}

#[test]
fn no_word_is_lost_below_a_floating_table_almost_as_tall_as_the_page() {
    // The floating table is from 30 to 190. The paragraph after it, tried below the line
    // before it first, goes to the next page, where its first line cannot go below the table
    // and runs over it instead. In Word 2010's mode, which does not cut such a table.
    let (pages, report) = body_in(CompatMode::Word2010, |style| {
        vec![
            words(style, 1),
            floating(style, (260.0, 160.0), on_page(20.0, 30.0)),
            words(style, 30),
        ]
    });
    let parts: Vec<_> = pages.iter().flat_map(body_parts).collect();
    assert!(parts.iter().all(|part| part.1 < 200.0), "{parts:?}");
    assert_eq!(parts.iter().map(|part| part.2).sum::<usize>(), 31);
    let [(_, message)] = &report[..] else {
        panic!("{report:?}");
    };
    assert!(message.starts_with("a line does not go around a floating object it holds"));
}

#[test]
fn a_table_that_starts_below_several_floating_tables_is_laid_out_once() {
    // Three floating tables of 10 pt, 25 apart, over which the table of the text, as wide as
    // the column, would run: it starts below the last, its one row laid out once.
    crate::tables::BANDS_LAID.with(|bands| bands.set(0));
    let (pages, report) = body(|style| {
        let mut blocks: Vec<Block> = [40.0, 65.0, 90.0]
            .map(|y| floating(style, (260.0, 10.0), on_page(20.0, y)))
            .into();
        blocks.push(words(style, 1));
        blocks.push(table_of(vec![row(style, 60.0)], 260.0, None).into());
        blocks
    });
    assert_eq!(tables(&pages[0])[3], [20.0, 100.0, 280.0, 160.0]);
    assert_eq!(report, []);
    let laid = crate::tables::BANDS_LAID.with(std::cell::Cell::get);
    // The floating tables' one band each, and the table of the text's.
    assert_eq!(laid, 4);
}

#[test]
fn a_floating_table_placed_past_an_edge_of_the_page_is_kept_on_it() {
    // Past the right, the left and the top edge of a page 300 by 200, in the body, in a
    // header, and aligned at the bottom of margins the table is taller than.
    let off = |position: TablePosition| {
        let (pages, report) =
            body(|style| vec![floating(style, (100.0, 40.0), position), line(style, "A")]);
        assert_eq!(report, []);
        tables(&pages[0])[0]
    };
    assert_eq!(off(on_page(1000.0, 100.0)), [200.0, 100.0, 300.0, 140.0]);
    assert_eq!(off(on_page(-1000.0, 100.0)), [0.0, 100.0, 100.0, 140.0]);
    assert_eq!(off(from_text(0.0, -1000.0)), [20.0, 0.0, 120.0, 40.0]);
    let bottom = from(
        (
            HorizontalReference::Page,
            HorizontalPlacement::Offset(Pt(30.0)),
        ),
        (
            VerticalReference::Margin,
            VerticalPlacement::Align(AnchorVerticalAlign::Bottom),
        ),
    );
    let (pages, _) = body(|style| vec![floating(style, (100.0, 190.0), bottom), line(style, "A")]);
    assert_eq!(tables(&pages[0])[0], [30.0, 0.0, 130.0, 190.0]);
    let (page, report) = header_page(CompatMode::Word2013, |style| {
        let table = floating(style, (100.0, 40.0), on_page(1000.0, -50.0));
        vec![table, line(style, "H")]
    });
    assert_eq!(tables(&page)[0], [200.0, 0.0, 300.0, 40.0]);
    // The table now reaches into the body, which the header's report says.
    assert_eq!(report.len(), 1);
}

#[test]
fn a_floating_table_wider_than_the_page_with_text_past_its_edge_is_reported() {
    // Its second column starts 320 pt from the page's left edge. The same table in a header
    // is reported too, and one whose text is all on the page is not: its shading past the
    // edge loses nothing.
    let wide = |x: f64, text_in_last: bool| {
        move |style| {
            let cell = |content: &str| Cell::default().with_blocks([line(style, content)]);
            let last = if text_in_last { cell("T") } else { cell("") };
            let rows = vec![Row::default().with_cells([cell("T"), last])];
            let table = table_of(rows, 300.0, Some(on_page(x, 50.0))).with_grid([Pt(300.0); 2]);
            Block::from(table)
        }
    };
    let past = PAST_THE_PAGE;
    let lay_body = |text_in_last| {
        let document = document(CompatMode::Word2013, |style| {
            vec![
                Section::new(setup())
                    .with_blocks([wide(20.0, text_in_last)(style), line(style, "A")]),
            ]
        });
        let (_, report) = lay(&document);
        report
            .entries()
            .iter()
            .filter(|entry| entry.message() == past)
            .count()
    };
    assert_eq!((lay_body(true), lay_body(false)), (1, 0));
    let document = document(CompatMode::Word2013, |style| {
        headed(style, vec![wide(20.0, true)(style), line(style, "H")])
    });
    let (_, report) = lay(&document);
    assert!(report.entries().iter().any(|entry| entry.message() == past));
}

#[test]
fn a_floating_table_of_a_chain_that_moves_leaves_nothing_on_the_page_it_left() {
    // The paragraph after the table is kept with the next one, which does not fit below
    // it: both go to the next page, and the first page keeps no record of the table.
    let (pages, _) = body(|style| {
        let mut blocks: Vec<Block> = (0..6).map(|_| words(style, 1)).collect();
        blocks.push(floating(style, (100.0, 20.0), from_text(100.0, 0.0)));
        let kept = spaced(0.0, 0.0).with_keep_next(true);
        blocks.push(text(style, "AAAA", kept));
        let whole = spaced(0.0, 0.0).with_keep_lines(true);
        blocks.push(text(style, &["AAAA"; 27].join(" "), whole));
        blocks
    });
    assert_eq!(pages.len(), 2);
    assert_eq!(
        pages
            .iter()
            .map(|page| page.tables.len())
            .collect::<Vec<_>>(),
        [0, 1]
    );
}

#[test]
fn header_rows_that_a_floating_table_leaves_no_room_start_the_next_page_together() {
    // The floating table is from 20 to 120 and leaves 60 pt below it: room for one of the
    // two header rows of 40 pt of the table of the text, not for both.
    let (pages, _) = body(|style| {
        let header = |_| row(style, 40.0).with_header(true);
        let mut rows: Vec<Row> = (0..2).map(header).collect();
        rows.push(row(style, 20.0));
        vec![
            floating(style, (100.0, 100.0), from_text(160.0, 0.0)),
            words(style, 1),
            table_of(rows, 200.0, None).into(),
        ]
    });
    assert_eq!(tables(&pages[0]).len(), 1);
    assert_eq!(tables(&pages[1]).len(), 3);
}

#[test]
fn a_floating_table_past_any_edge_of_the_page_is_reported() {
    // A table wider or taller than the page of 300 by 200 keeps the place it is given:
    // past the left edge, the top and the bottom it is reported too.
    let past = |rows: usize, width: f64, x: f64, y: f64| {
        let (page, report) = {
            let document = document(CompatMode::Word2013, |style| {
                let rows = (0..rows).map(|_| row(style, 40.0)).collect();
                let table = table_of(rows, width, Some(on_page(x, y))).into();
                headed(style, vec![table, line(style, "H")])
            });
            let (mut laid, report) = lay(&document);
            (laid.pages.remove(0), report)
        };
        let reported = report
            .entries()
            .iter()
            .any(|entry| entry.message() == PAST_THE_PAGE);
        (tables(&page)[0], reported)
    };
    assert_eq!(
        past(1, 400.0, -50.0, 50.0),
        ([-50.0, 50.0, 350.0, 90.0], true)
    );
    assert_eq!(
        past(6, 100.0, 30.0, -50.0),
        ([30.0, -50.0, 130.0, -10.0], true)
    );
    assert_eq!(past(6, 100.0, 30.0, 0.0), ([30.0, 0.0, 130.0, 40.0], true));
    assert_eq!(
        past(1, 100.0, 30.0, 50.0),
        ([30.0, 50.0, 130.0, 90.0], false)
    );
}

/// Whether the report of a header with a table of `rows` and these widths of its column,
/// at this position, says that it reaches past the page.
fn past_in_a_header(
    (width, position): (f64, TablePosition),
    rows: impl FnOnce(&mut Document, RunStyleId) -> Vec<Row>,
) -> bool {
    let mut document = Document::new(DocumentSettings::default());
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let rows = rows(&mut document, style);
    let table = table_of(rows, width, Some(position)).into();
    for section in headed(style, vec![table, line(style, "H")]) {
        document.add_section(section);
    }
    let (_, report) = lay(&document);
    report
        .entries()
        .iter()
        .any(|entry| entry.message() == PAST_THE_PAGE)
}

/// A paragraph with a picture of this size.
fn picture(document: &mut Document, style: RunStyleId, size: (f64, f64)) -> Block {
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let object = InlineObject::new(
        ObjectContent::Picture(Picture::new(image)),
        Size::new(Pt(size.0), Pt(size.1)),
    );
    Paragraph::new(style)
        .with_inlines([Inline::Object(object)])
        .into()
}

fn cell_row(height: f64, blocks: Vec<Block>) -> Row {
    Row::default()
        .with_height(RowHeight::Exact(Pt(height)))
        .with_cells([Cell::default().with_blocks(blocks)])
}

#[test]
fn a_floating_table_taller_than_its_page_is_reported_whatever_is_past_the_edge() {
    let at = |y: f64| (100.0, on_page(30.0, y));
    // Its picture is all below the page of 200 pt.
    assert!(past_in_a_header(at(10.0), |document, style| {
        let mut rows: Vec<Row> = (0..6).map(|_| row(style, 40.0)).collect();
        let picture = picture(document, style, (20.0, 20.0));
        rows.push(cell_row(40.0, vec![picture]));
        rows
    }));
    // Empty rows with their shading.
    assert!(past_in_a_header(at(10.0), |_, style| {
        let mut rows = vec![row(style, 40.0)];
        rows.extend((0..5).map(|_| cell_row(40.0, vec![line(style, "")])));
        rows
    }));
    // The upper part of its first line, whose baseline is on the page.
    assert!(past_in_a_header(at(-9.0), |_, style| {
        let mut rows = vec![row(style, 40.0)];
        rows.extend((0..5).map(|_| cell_row(40.0, vec![line(style, "")])));
        rows
    }));
    // The shading of its empty first row is past the top, all the rest on the page.
    assert!(past_in_a_header(at(-60.0), |_, style| {
        let empty = || cell_row(40.0, vec![line(style, "")]);
        let mut rows = vec![empty(), empty(), row(style, 40.0)];
        rows.extend((0..3).map(|_| empty()));
        rows
    }));
    // As tall as the page, it is on it.
    assert!(!past_in_a_header(at(10.0), |_, style| {
        (0..5).map(|_| row(style, 40.0)).collect()
    }));
}

#[test]
fn what_sticks_out_of_a_floating_table_past_the_page_is_reported_unless_a_clip_hides_it() {
    // A picture 60 wide in a column of 40 at the right edge of the page.
    let right = (40.0, on_page(260.0, 50.0));
    assert!(past_in_a_header(right, |document, style| {
        vec![cell_row(40.0, vec![picture(document, style, (60.0, 20.0))])]
    }));
    // Text that its indent takes out of a table at the left edge of the page.
    assert!(past_in_a_header((100.0, on_page(0.0, 50.0)), |_, style| {
        let props = spaced(0.0, 0.0).with_indent(Indent::default().with_start(Pt(-20.0)));
        vec![cell_row(40.0, vec![text(style, "A", props)])]
    }));
    // Lines below a row of exact height at the foot of the page are cut off by the row.
    assert!(!past_in_a_header(
        (100.0, on_page(30.0, 160.0)),
        |_, style| { vec![cell_row(40.0, (0..4).map(|_| line(style, "T")).collect())] }
    ));
}

#[test]
fn a_floating_table_of_the_body_taller_than_its_page_keeps_every_row() {
    let (pages, report) = body(|style| {
        vec![
            tall(style, 10, 100.0, on_page(30.0, 10.0)),
            line(style, "A"),
        ]
    });
    assert_eq!(report, []);
    let rows: usize = pages.iter().map(|page| tables(page).len()).sum();
    assert_eq!(rows, 10);
}

#[test]
fn a_floating_table_is_left_in_the_text_by_its_first_line_as_it_stands_beside_it() {
    // Seven lines end at 160. The first line of the paragraph after them holds a word of
    // 40 pt, too tall for the room below them; beside the table that word goes to the next
    // line, so the first one stays, and the table, which would end at 280, is laid out in
    // the text with all its rows.
    let mut document = document(CompatMode::Word2013, |_| Vec::new());
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let large = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(40.0)),
    );
    let mut blocks: Vec<Block> = (0..7).map(|_| words(style, 1)).collect();
    blocks.push(tall(style, 4, 100.0, from_text(0.0, 0.0)));
    let after = Paragraph::new(style)
        .with_props(ParagraphProps::default().with_widow_control(false))
        .with_inlines([
            Inline::text("AAAA ".repeat(6), style),
            Inline::text("AAAA ", large),
            Inline::text("AAAA ".repeat(20), style),
        ]);
    blocks.push(after.into());
    document.add_section(Section::new(setup()).with_blocks(blocks));
    let (laid, report) = lay(&document);
    let boxes: Vec<[f64; 4]> = laid.pages.iter().flat_map(tables).collect();
    assert_eq!(boxes.len(), 4, "{boxes:?}");
    assert!(boxes.iter().all(|at| at[3] <= 180.0), "{boxes:?}");
    assert_eq!(messages(&report), []);
}

#[test]
fn a_floating_table_moved_up_to_end_on_the_page_is_laid_out_in_the_text() {
    // With no bottom margin the text goes down to the page's edge. Seven lines end at 160,
    // and a table of 120 pt measured from the line after them would end at 280: moved up to
    // end on the page it would run over the lines above.
    for mode in [CompatMode::Word2010, CompatMode::Word2013] {
        let document = document(mode, |style| {
            let mut blocks: Vec<Block> = (0..7).map(|_| words(style, 1)).collect();
            blocks.push(tall(style, 4, 100.0, from_text(100.0, 0.0)));
            blocks.push(words(style, 1));
            let margins = setup().margins().with_bottom(Pt(0.0));
            vec![Section::new(setup().with_margins(margins)).with_blocks(blocks)]
        });
        let (laid, report) = lay(&document);
        let first = tables(&laid.pages[0]);
        assert!(first.iter().all(|at| at[1] >= 160.0), "{first:?}");
        assert_eq!(messages(&report), []);
    }
}

#[test]
fn a_floating_table_goes_with_a_line_that_the_notes_of_its_page_move_on() {
    // Under a footnote, the room below the text of a line of triple spacing may not pass
    // the bottom of the text from Word 2013 on: the line goes to the next page, and its
    // table, for which there is room, floats there.
    use crate::ir::{Note, NoteKind};
    let mut document = document(CompatMode::Word2013, |_| Vec::new());
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let note = document.add_note(Note::new(NoteKind::Footnote, [line(style, "N")]));
    let first = Paragraph::new(style)
        .with_props(spaced(0.0, 0.0))
        .with_inlines([
            Inline::text("B", style),
            Inline::note_reference(note, false, style),
        ]);
    let mut blocks: Vec<Block> = vec![first.into()];
    blocks.extend((0..5).map(|_| words(style, 1)));
    let rows = (0..2).map(|_| row(style, 20.0)).collect();
    blocks.push(table_of(rows, 60.0, Some(from_text(100.0, 0.0))).into());
    let triple = ParagraphProps::default()
        .with_widow_control(false)
        .with_spacing(Spacing::default().with_line(LineSpacing::Multiple(3.0)));
    blocks.push(text(style, "AAAA", triple));
    document.add_section(Section::new(setup()).with_blocks(blocks));
    let (laid, report) = lay(&document);
    let drawn: Vec<usize> = laid.pages.iter().map(|page| tables(page).len()).collect();
    assert_eq!(drawn, [0, 2]);
    assert_eq!(messages(&report), []);
}

#[test]
fn what_a_table_with_a_position_holds_past_the_page_is_reported_in_the_text_too() {
    // A table with a position that is laid out in the text keeps its place across, so its
    // second column, 320 pt from its first, may be past an edge of the page of 300 pt.
    let wide = |style: RunStyleId, rows: usize, position: TablePosition| {
        let cell = || Cell::default().with_blocks([line(style, "T")]);
        let rows = (0..rows).map(|_| {
            Row::default()
                .with_height(RowHeight::Exact(Pt(30.0)))
                .with_cells([cell(), cell()])
        });
        Block::from(
            table_of(rows.collect(), 300.0, Some(position)).with_grid([Pt(100.0), Pt(400.0)]),
        )
    };
    let reported = |document: &Document| {
        let (_, report) = lay(document);
        let entries = report.entries().iter();
        entries.filter(|e| e.message() == PAST_THE_PAGE).count()
    };
    let across = |placement| {
        from(
            (HorizontalReference::Column, placement),
            (
                VerticalReference::Paragraph,
                VerticalPlacement::Offset(Pt(0.0)),
            ),
        )
    };
    // Taller than the body, in the body: at the right, at the centre and far left.
    for placement in [
        HorizontalPlacement::Align(AnchorHorizontalAlign::Right),
        HorizontalPlacement::Align(AnchorHorizontalAlign::Center),
        HorizontalPlacement::Offset(Pt(-4000.0)),
    ] {
        let laid = document(CompatMode::Word2013, |style| {
            let blocks = [wide(style, 8, across(placement)), line(style, "A")];
            vec![Section::new(setup()).with_blocks(blocks)]
        });
        assert_eq!(reported(&laid), 1, "{placement:?}");
    }
    let right = across(HorizontalPlacement::Offset(Pt(200.0)));
    // Where it stays at its column's start: in a header, without a paragraph after it,
    // and in a cell of a table without a position. The second column starts 420 pt from
    // the page's left edge.
    let far = |style: RunStyleId| {
        let cell = || Cell::default().with_blocks([line(style, "T")]);
        let row = Row::default().with_cells([cell(), cell()]);
        Block::from(table_of(vec![row], 500.0, Some(right)).with_grid([Pt(400.0), Pt(100.0)]))
    };
    let header = document(CompatMode::Word2013, |style| {
        headed(style, vec![line(style, "H"), far(style)])
    });
    assert_eq!(reported(&header), 1);
    let nested = document(CompatMode::Word2013, |style| {
        let cell = Cell::default().with_blocks([far(style), line(style, "A")]);
        let outer = table_of(vec![Row::default().with_cells([cell])], 260.0, None);
        vec![Section::new(setup()).with_blocks([outer.into(), line(style, "A")])]
    });
    assert_eq!(reported(&nested), 1);
    // On the page, nothing is.
    let on = document(CompatMode::Word2013, |style| {
        let narrow = tall(style, 8, 60.0, right);
        vec![Section::new(setup()).with_blocks([narrow, line(style, "A")])]
    });
    assert_eq!(reported(&on), 0);
}

#[test]
fn neither_its_indent_nor_its_alignment_changes_the_width_of_a_floating_table() {
    // As wide as the text, 260 pt, so that the room of a table in the text would be 260
    // less its indent.
    for mode in [CompatMode::Word2007, CompatMode::Word2013] {
        let drawn = |change: fn(TableProps) -> TableProps| {
            let (page, _) = header_page(mode, |style| {
                let table = table_of(vec![row(style, 40.0)], 100.0, Some(on_page(30.0, 90.0)));
                let props = table
                    .props()
                    .clone()
                    .with_layout(TableLayout::Autofit)
                    .with_width(PreferredWidth::Percent(100.0));
                vec![table.with_props(change(props)).into(), line(style, "A")]
            });
            tables(&page)
        };
        let plain = drawn(|props| props);
        assert_eq!(
            drawn(|props| props.with_indent(Pt(20.0))),
            plain,
            "{mode:?}"
        );
        assert_eq!(
            drawn(|props| props.with_indent(Pt(-20.0))),
            plain,
            "{mode:?}"
        );
        let centred = |props: TableProps| props.with_alignment(TableAlignment::Center);
        assert_eq!(drawn(centred), plain, "{mode:?}");
    }
}

#[test]
fn spaces_past_the_edge_of_the_page_are_not_text_past_it() {
    // A column of 40 pt at the right edge of the page, its text from 265 to 295: the 20
    // spaces after `A` end past 300, and so do those of a line aligned at the end.
    let at = (40.0, on_page(260.0, 50.0));
    let end = ParagraphProps::default().with_alignment(Alignment::End);
    for props in [ParagraphProps::default(), end] {
        assert!(!past_in_a_header(at, |_, style| {
            let spaces = text(style, &format!("A{}", " ".repeat(20)), props);
            vec![cell_row(40.0, vec![spaces])]
        }));
    }
    // Text that starts past the edge is, spaces before it or not: in a column wider than
    // the page, at its left edge, `A` after 125 spaces starts past 300.
    assert!(past_in_a_header((400.0, on_page(0.0, 50.0)), |_, style| {
        let spaces = line(style, &format!("{}A", " ".repeat(125)));
        vec![cell_row(40.0, vec![spaces])]
    }));
}

#[test]
fn a_letter_that_ends_past_the_edge_of_the_page_is_text_past_it() {
    // Text from the page's left edge, aligned at the end, in a column 10 pt wider than the
    // room for it. A letter is 6 pt wide: with room for 302 pt the last one is from 296 to
    // 302, over the edge at 300, and with room for 300 pt it ends at the edge. The space
    // after it changes nothing.
    let past = |width: f64, content: &str| {
        past_in_a_header((width, on_page(0.0, 50.0)), |_, style| {
            let end = spaced(0.0, 0.0).with_alignment(Alignment::End);
            vec![cell_row(40.0, vec![text(style, content, end)])]
        })
    };
    for content in ["AAAA", "AAAA "] {
        assert_eq!(
            (past(310.0, content), past(312.0, content)),
            (false, true),
            "{content:?}"
        );
    }
}

#[test]
fn a_line_under_spaces_past_the_edge_of_the_page_shows_and_the_spaces_do_not() {
    // `A` and 125 no-break spaces, as in the blank of a form, from 0 to 318.5 in a column
    // wider than the page of 300: underlined they are reported, and struck through too.
    let past = |style: fn(RunStyle) -> RunStyle| {
        past_in_a_header((400.0, on_page(0.0, 50.0)), |document, _| {
            let fonts = RunFonts::new("Officewright Test");
            let id = document.add_run_style(style(
                RunStyle::default().with_fonts(fonts).with_size(Pt(10.0)),
            ));
            let blank = Paragraph::new(id)
                .with_props(spaced(0.0, 0.0))
                .with_inlines([Inline::text(format!("A{}", "\u{A0}".repeat(125)), id)]);
            vec![cell_row(40.0, vec![blank.into()])]
        })
    };
    assert!(!past(|style| style));
    assert!(past(
        |style| style.with_underline(Some(Underline::default()))
    ));
    assert!(past(|style| style.with_strike(true)));
}

/// Whether the report of a header with a floating table 400 pt wide at the left edge of the
/// page of 300, which holds the paragraph `make` gives in `font`, says that it reaches past
/// the page.
fn past_in_font(font: Vec<u8>, make: impl FnOnce(RunStyleId) -> Block) -> bool {
    let family = "Officewright Font";
    let mut document = Document::new(DocumentSettings::default());
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new(family))
            .with_size(Pt(10.0)),
    );
    let rows = vec![cell_row(40.0, vec![make(style)])];
    let table = table_of(rows, 400.0, Some(on_page(0.0, 50.0))).into();
    for section in headed(style, vec![table, line(style, "A")]) {
        document.add_section(section);
    }
    let book = book(vec![minimal(), renamed(font, family)]);
    let mut fonts = Fonts::new(&book);
    paginate(&document, &mut fonts, &mut Shaper::new(), 100).expect("pages");
    fonts
        .into_report()
        .entries()
        .iter()
        .any(|entry| entry.message() == PAST_THE_PAGE)
}

#[test]
fn a_tab_leader_past_the_edge_of_the_page_is_reported() {
    // A tab from the page's left edge to its stop, in a column wider than the page: its
    // leader shows, the tab alone does not.
    let past = |stop: f64, leader: TabLeader| {
        past_in_font(with_period(minimal()), |style| {
            let stop = TabStop::default()
                .with_position(Pt(stop))
                .with_leader(leader);
            Paragraph::new(style)
                .with_props(spaced(0.0, 0.0).with_tabs([stop]))
                .with_inlines([Inline::tab(style)])
                .into()
        })
    };
    assert_eq!(
        (past(280.0, TabLeader::Dot), past(340.0, TabLeader::Dot)),
        (false, true)
    );
    assert!(!past(340.0, TabLeader::None));
    // A leader draws whole dots, of 6 pt from the page's left edge: the last one ends at the
    // edge, at 300, though the tab goes on to 303.
    assert!(!past(303.0, TabLeader::Dot));
}

#[test]
fn borders_past_a_side_of_the_page_lose_nothing() {
    // A table from edge to edge of the page and past both, its text on the page.
    let document = document(CompatMode::Word2013, |style| {
        let line_of = BorderSide::Line(Border::default().with_width(Pt(2.0)));
        let borders = TableBorders::default()
            .with_top(line_of)
            .with_bottom(line_of);
        let rows = vec![cell_row(40.0, vec![line(style, "A")])];
        let table = table_of(rows, 400.0, Some(on_page(0.0, 50.0)));
        let props = table.props().clone().with_borders(borders);
        headed(
            style,
            vec![table.with_props(props).into(), line(style, "A")],
        )
    });
    let (laid, report) = lay(&document);
    let long = |item: &DisplayItem| matches!(item, DisplayItem::Line(l) if l.to.x.0 > 300.0);
    assert!(laid.pages[0].items.iter().any(long));
    assert!(
        report
            .entries()
            .iter()
            .all(|entry| entry.message() != PAST_THE_PAGE)
    );
}

#[test]
fn spaces_of_a_symbol_font_past_the_edge_of_the_page_are_not_text_past_it() {
    // They stand for U+F020, which is no white space of Unicode's.
    let past =
        |content: &str| past_in_font(with_symbol_cmap(minimal()), |style| line(style, content));
    assert!(!past(&format!("A{}", " ".repeat(125))));
    assert!(past(&format!("{}A", " ".repeat(125))));
}

#[test]
fn text_past_the_bottom_of_the_page_is_reported_where_its_table_ends_on_it() {
    // The row is from 150 to 190 on a page of 200, its text 60 pt lower than its line.
    let past = |position: f64| {
        past_in_a_header((100.0, on_page(30.0, 150.0)), |document, _| {
            let id = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_position(Pt(position)),
            );
            vec![cell_row(40.0, vec![line(id, "A")])]
        })
    };
    assert_eq!((past(0.0), past(-60.0)), (false, true));
}

#[test]
fn a_table_without_a_position_past_the_edge_of_the_page_is_not_called_floating() {
    let lay_with = |position: Option<TablePosition>, in_header: bool| {
        let document = document(CompatMode::Word2013, |style| {
            let end = spaced(0.0, 0.0).with_alignment(Alignment::End);
            let rows = vec![cell_row(40.0, vec![text(style, "AAAA", end)])];
            let blocks = vec![table_of(rows, 400.0, position).into(), line(style, "A")];
            if in_header {
                headed(style, blocks)
            } else {
                vec![Section::new(setup()).with_blocks(blocks)]
            }
        });
        let (_, report) = lay(&document);
        report
            .entries()
            .iter()
            .any(|entry| entry.message() == PAST_THE_PAGE)
    };
    for in_header in [false, true] {
        let reported = [None, Some(on_page(0.0, 50.0))].map(|at| lay_with(at, in_header));
        assert_eq!(reported, [false, true], "in a header: {in_header}");
    }
}

#[test]
fn a_clip_hides_only_what_it_keeps_on_the_page_and_only_until_it_ends() {
    // A table wider than the page at its left edge: its second column ends past it, its
    // third starts past it, and its first is on the page.
    let wide = |rows: fn(RunStyleId) -> Vec<Row>| {
        let document = document(CompatMode::Word2013, |style| {
            let table = table_of(rows(style), 460.0, Some(on_page(0.0, 50.0))).with_grid([
                Pt(100.0),
                Pt(300.0),
                Pt(60.0),
            ]);
            headed(style, vec![table.into(), line(style, "H")])
        });
        let (_, report) = lay(&document);
        report
            .entries()
            .iter()
            .any(|entry| entry.message() == PAST_THE_PAGE)
    };
    // A cell past the edge that its row of exact height cuts: the clip is off the page too.
    assert!(wide(|style| {
        let empty = || Cell::default().with_blocks([line(style, "")]);
        let cut = Cell::default().with_blocks((0..3).map(|_| line(style, "T")));
        vec![
            Row::default()
                .with_height(RowHeight::Exact(Pt(20.0)))
                .with_cells([empty(), empty(), cut]),
        ]
    }));
    // A cell on the page that its row cuts, and after it text past the edge that nothing
    // cuts.
    assert!(wide(|style| {
        let empty = || Cell::default().with_blocks([line(style, "")]);
        let cut = Cell::default().with_blocks((0..3).map(|_| line(style, "T")));
        let far = Cell::default().with_blocks([line(style, "T")]);
        vec![
            Row::default()
                .with_height(RowHeight::Exact(Pt(20.0)))
                .with_cells([cut, empty(), empty()]),
            Row::default().with_cells([empty(), empty(), far]),
        ]
    }));
}

#[test]
fn a_picture_past_the_bottom_of_a_floating_table_on_the_page_is_reported() {
    // The row ends at the bottom of the page of 200 pt, and its picture, drawn whole, is
    // 30 pt taller than the row.
    assert!(past_in_a_header(
        (100.0, on_page(30.0, 160.0)),
        |document, style| { vec![cell_row(40.0, vec![picture(document, style, (20.0, 70.0))])] }
    ));
}
