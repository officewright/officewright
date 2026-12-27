//! Floating tables on pages (`crate::ir::TablePosition`, `display::table_position`): pages
//! of 300 by 200 pt with margins of 20, their header and footer 10 pt from the edges, and
//! exact lines of 20 pt of the test font at 10 pt, whose `A` is 6 pt and space 2.5 pt. A
//! line's baseline is 16 pt below its top.

use officewright_core::{Color, PageSize, Pt};

use super::{Page, Paginated, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchorHorizontalAlign, AnchorVerticalAlign, Block, Border, BorderSide, Cell, CellMargins,
    ColorValue, CompatMode, Document, DocumentSettings, Field, FieldKind, HeaderFooterSet,
    HorizontalAnchor, HorizontalPlacement, HorizontalReference, Inline, Insets, LineSpacing,
    Margins, PageSetup, Paragraph, ParagraphBorders, ParagraphProps, Row, RowHeight, RunFonts,
    RunStyle, RunStyleId, Section, Shading, Spacing, Table, TableAlignment, TableBorders,
    TableLayout, TablePosition, TableProps, VerticalAnchor, VerticalPlacement, VerticalReference,
};
use crate::report::{LayoutReport, ReportKind};
use crate::shape::Shaper;
use crate::testing::{book, minimal};

const IN_THE_TEXT: &str = "floating tables are laid out in the text where they are anchored";
const NOT_AROUND: &str = "text does not wrap around the floating objects of headers, footers and \
                          notes yet: it runs over or under them";

fn setup() -> PageSetup {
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
fn spaced(before: f64, after: f64) -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(before))
            .with_after(Pt(after)),
    )
}

/// A paragraph of this text with these properties.
fn text(style: RunStyleId, text: &str, props: ParagraphProps) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines([Inline::text(text, style)])
        .into()
}

/// A line of this text.
fn line(style: RunStyleId, content: &str) -> Block {
    text(style, content, spaced(0.0, 0.0))
}

/// Where a table is: from this reference across and down.
fn from(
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
fn on_page(x: f64, y: f64) -> TablePosition {
    from(
        (
            HorizontalReference::Page,
            HorizontalPlacement::Offset(Pt(x)),
        ),
        (VerticalReference::Page, VerticalPlacement::Offset(Pt(y))),
    )
}

/// A table this far from the left margin and from the top of the paragraph after it.
fn from_text(x: f64, y: f64) -> TablePosition {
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
fn row(style: RunStyleId, height: f64) -> Row {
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
fn table_of(rows: Vec<Row>, width: f64, position: Option<TablePosition>) -> Table {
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
fn floating(style: RunStyleId, size: (f64, f64), position: TablePosition) -> Block {
    table_of(vec![row(style, size.1)], size.0, Some(position)).into()
}

/// A document of this mode of the test font at 10 pt with the sections `make` gives.
fn document(mode: CompatMode, make: impl FnOnce(RunStyleId) -> Vec<Section>) -> Document {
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
fn messages(report: &LayoutReport) -> Vec<(String, String)> {
    report
        .entries()
        .iter()
        .filter(|entry| entry.kind() == ReportKind::FeatureUnsupported)
        .map(|entry| (entry.location().to_string(), entry.message().to_owned()))
        .collect()
}

/// The boxes of the tables of `page`, by their shading, in the order they are drawn: left,
/// top, right and bottom.
fn tables(page: &Page) -> Vec<[f64; 4]> {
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
fn starts(page: &Page, wanted: &str) -> Vec<(f64, f64)> {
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
        assert_eq!(place(mode, (Margin, right), middle), (180.0, 80.0));
        // Page 1 is odd, so its outer side is the right one.
        let outside = AnchorHorizontalAlign::Outside;
        assert_eq!(place(mode, (Margin, outside), middle), (180.0, 80.0));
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
    // A hypothesis: as a table in the text at the end of its column, whose grid ends there
    // before Word 2013's mode, and whose border ends there from it on.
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
    assert_eq!(end(CompatMode::Word2010), 280.0);
    assert_eq!(end(CompatMode::Word2013), 278.0);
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
    // keeps 5 pt from its top is within 5 pt of it, and one that ends at 10 is above it.
    let reports = |y: f64, distances: Insets| {
        header_page(CompatMode::Word2013, |style| {
            let position = on_page(100.0, y).with_distances(distances);
            vec![floating(style, (50.0, 10.0), position), line(style, "A")]
        })
        .1
        .iter()
        .any(|(_, message)| message == NOT_AROUND)
    };
    let none = Insets::default();
    assert!(reports(20.0, none));
    assert!(!reports(30.0, none));
    assert!(reports(30.0, none.with_top(Pt(5.0))));
    assert!(!reports(0.0, none));
    assert!(reports(0.0, none.with_bottom(Pt(5.0))));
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
