//! Text wrapped around floating objects on pages (`Pager::wrap`, `crate::wrap`), and lines
//! whose glyphs reach past the bottom edge of their page (`crate::edges`): pages of
//! 300 by 200 pt with margins of 20, so a body from 20 to 280 across and from 20 to 180
//! down, and exact lines of 20 pt of the test font at 10 pt, whose `A` is 6 pt and space
//! 2.5 pt: a word `AAAA` is 24 pt, `k` words are `26.5 k - 2.5`, so 9 fit the column's
//! 260, 5 fit 150 and 3 fit 100. A line's baseline is 16 pt below its top.

use officewright_core::{Color, PageSize, Pt};

use super::{Page, Paginated, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchorHorizontalAlign, AnchoredObject, Block, Cell, CompatMode, Document, DocumentSettings,
    HeaderFooterSet, HorizontalAnchor, HorizontalPlacement, HorizontalReference, ImageData,
    ImageFormat, Inline, InlineObject, Insets, LineSpacing, ListItem, Margins, ObjectContent,
    PageSetup, Paragraph, ParagraphProps, Picture, Row, RunFonts, RunStyle, RunStyleId, Section,
    Size, Spacing, TabLeader, TabStop, Table, VerticalAnchor, VerticalPlacement, VerticalPosition,
    VerticalReference, Wrap, WrapSide,
};
use crate::report::LayoutReport;
use crate::shape::Shaper;
use crate::testing::{book, minimal};

fn setup() -> PageSetup {
    PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0)),
    )
}

fn exact() -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0)),
    )
}

/// `count` words `AAAA`, a space between each two.
fn words(count: usize, style: RunStyleId) -> Inline {
    Inline::text(vec!["AAAA"; count].join(" "), style)
}

/// A paragraph of exact lines that starts with `objects`, then `count` words.
fn paragraph(style: RunStyleId, objects: Vec<Inline>, count: usize) -> Block {
    let mut inlines = objects;
    inlines.push(words(count, style));
    Paragraph::new(style)
        .with_props(exact())
        .with_inlines(inlines)
        .into()
}

/// How text wraps around a picture: its wrapping, side and distances.
#[derive(Clone, Copy)]
struct Wrapping {
    wrap: Wrap,
    side: WrapSide,
    /// Left, top, right, bottom.
    distances: [f64; 4],
}

impl Wrapping {
    fn square(distances: [f64; 4]) -> Self {
        Self {
            wrap: Wrap::Square,
            side: WrapSide::BothSides,
            distances,
        }
    }
}

/// A picture of `size` at `across` from the margin (an offset, or right or centred) and
/// `down` from its paragraph's top, wrapped as `wrapping` says.
fn picture(
    document: &mut Document,
    size: (f64, f64),
    across: HorizontalPlacement,
    down: (VerticalReference, f64),
    wrapping: Wrapping,
) -> Inline {
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let [left, top, right, bottom] = wrapping.distances;
    Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(size.0), Pt(size.1)),
            HorizontalAnchor::default()
                .with_relative_to(HorizontalReference::Margin)
                .with_placement(across),
            VerticalAnchor::default()
                .with_relative_to(down.0)
                .with_placement(VerticalPlacement::Offset(Pt(down.1))),
        )
        .with_wrap(wrapping.wrap)
        .with_wrap_side(wrapping.side)
        .with_distances(
            Insets::default()
                .with_left(Pt(left))
                .with_top(Pt(top))
                .with_right(Pt(right))
                .with_bottom(Pt(bottom)),
        ),
    )
}

fn at(x: f64) -> HorizontalPlacement {
    HorizontalPlacement::Offset(Pt(x))
}

fn from_paragraph(y: f64) -> (VerticalReference, f64) {
    (VerticalReference::Paragraph, y)
}

/// A document of the test font at 10 pt whose one section of `setup()` holds the blocks
/// `make` gives.
fn document(make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Block>) -> Document {
    document_in(CompatMode::Word2007, make)
}

/// [`document`] in the compatibility mode `mode`.
fn document_in(
    mode: CompatMode,
    make: impl FnOnce(RunStyleId, &mut Document) -> Vec<Block>,
) -> Document {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let blocks = make(style, &mut document);
    document.add_section(Section::new(setup()).with_blocks(blocks));
    document
}

fn lay(document: &Document) -> (Paginated, LayoutReport) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let laid = paginate(document, &mut fonts, &mut shaper, 100).expect("pages");
    (laid, fonts.into_report())
}

fn messages(report: &LayoutReport) -> Vec<String> {
    report
        .entries()
        .iter()
        .map(|entry| entry.message().to_owned())
        .collect()
}

/// The lines of the body of `page` by their glyphs: where each starts across, and its
/// baseline, top to bottom.
fn lines(page: &Page) -> Vec<(f64, f64)> {
    let mut lines: Vec<(f64, f64)> = Vec::new();
    for item in page.items.iter().skip(page.frame_items) {
        let DisplayItem::Glyphs(run) = item else {
            continue;
        };
        let (x, y) = (run.origin.x.0, run.origin.y.0);
        match lines.iter_mut().find(|line| (line.1 - y).abs() < 1e-9) {
            Some(line) => line.0 = line.0.min(x),
            None => lines.push((x, y)),
        }
    }
    lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    lines
}

/// The words on each line of the body of `page`, top to bottom.
fn words_per_line(page: &Page) -> Vec<usize> {
    let mut lines: Vec<(f64, usize)> = Vec::new();
    for item in page.items.iter().skip(page.frame_items) {
        let DisplayItem::Glyphs(run) = item else {
            continue;
        };
        let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
        let count = text.split_whitespace().count();
        let y = run.origin.y.0;
        match lines.iter_mut().find(|line| (line.0 - y).abs() < 1e-9) {
            Some(line) => line.1 += count,
            None => lines.push((y, count)),
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.into_iter().map(|(_, count)| count).collect()
}

/// The parts of the lines of the body of `page`, top to bottom and from left to right:
/// where each starts across, its baseline, and its text. A part ends where the next glyph
/// on its baseline is more than 20 pt further on, as no glyph and space of the test font
/// are.
pub(super) fn parts(page: &Page) -> Vec<(f64, f64, String)> {
    let mut clusters: Vec<(f64, f64, &str)> = Vec::new();
    for item in page.items.iter().skip(page.frame_items) {
        let DisplayItem::Glyphs(run) = item else {
            continue;
        };
        for cluster in &run.clusters {
            let x = run.origin.x.0 + cluster.glyphs.first().map_or(0.0, |glyph| glyph.x.0);
            clusters.push((run.origin.y.0, x, &cluster.text));
        }
    }
    clusters.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut parts: Vec<(f64, f64, String)> = Vec::new();
    let mut last_x = f64::NEG_INFINITY;
    for (y, x, text) in clusters {
        match parts.last_mut() {
            Some(part) if (part.1 - y).abs() < 1e-9 && x - last_x <= 20.0 => part.2.push_str(text),
            _ => parts.push((x, y, text.to_owned())),
        }
        last_x = x;
    }
    for part in &mut parts {
        part.2 = part.2.trim().to_owned();
    }
    parts
}

/// The words of each of `parts`.
pub(super) fn words_per_part(parts: &[(f64, f64, String)]) -> Vec<usize> {
    parts
        .iter()
        .map(|part| part.2.split_whitespace().count())
        .collect()
}

/// A picture 60 by 50 centred between the margins, from 120 to 180, at its paragraph's
/// top, 10 pt from the text on its left and right: the room beside it is from 20 to 110
/// and from 190 to 280, 90 pt each, which takes 3 words.
fn centred(document: &mut Document) -> Inline {
    let center = HorizontalPlacement::Align(AnchorHorizontalAlign::Center);
    let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
    picture(
        document,
        (60.0, 50.0),
        center,
        from_paragraph(0.0),
        wrapping,
    )
}

#[test]
fn lines_beside_an_object_wrapped_square_start_its_distance_past_it() {
    // E-wrap-square case 01: a picture at the margin, at its paragraph's top, 9 pt from the
    // text beside it; here 100 by 50 at 20, 10 pt: the lines whose boxes meet it, from 20,
    // 40 and 60 (whose top is above its bottom at 70), start at 130 and take 5 words; the
    // line from 80 starts at the margin and takes 9.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 20)]
    });
    let (laid, report) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        lines(page),
        [(130.0, 36.0), (130.0, 56.0), (130.0, 76.0), (20.0, 96.0)]
    );
    assert_eq!(words_per_line(page), [5, 5, 5, 5]);
    assert_eq!(page.exclusions.len(), 1);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));

    // E-wrap-square case 02: at the right margin the lines end its distance before it, at
    // 170, so they take 5 words too, starting at the margin.
    let document = self::document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let right = HorizontalPlacement::Align(AnchorHorizontalAlign::Right);
        let object = picture(
            document,
            (100.0, 50.0),
            right,
            from_paragraph(0.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 20)]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        lines(page),
        [(20.0, 36.0), (20.0, 56.0), (20.0, 76.0), (20.0, 96.0)]
    );
    assert_eq!(words_per_line(page), [5, 5, 5, 5]);
}

#[test]
fn text_goes_on_the_side_of_an_object_that_its_wrap_side_allows() {
    // A picture 40 wide 100 pt from the margin, from 120 to 160, with no distances: 100 pt
    // on its left (3 words), 120 on its right (4 words). E-wrap-square cases 04 (largest),
    // 05 (left) and 06 (right); on both sides, a line takes both, as in case 03.
    let case = |side: WrapSide| {
        let document = document(|style, document| {
            let wrapping = Wrapping {
                side,
                ..Wrapping::square([0.0; 4])
            };
            let object = picture(
                document,
                (40.0, 50.0),
                at(100.0),
                from_paragraph(0.0),
                wrapping,
            );
            vec![paragraph(style, vec![object], 12)]
        });
        let (laid, report) = lay(&document);
        let page = &laid.pages[0];
        assert!(messages(&report).is_empty(), "{:?}", messages(&report));
        let parts = parts(page);
        let starts: Vec<(f64, f64)> = parts.iter().map(|part| (part.0, part.1)).collect();
        (starts, words_per_part(&parts))
    };
    let left = [(20.0, 36.0), (20.0, 56.0), (20.0, 76.0), (20.0, 96.0)];
    let right = [(160.0, 36.0), (160.0, 56.0), (160.0, 76.0)];
    assert_eq!(case(WrapSide::Left), (left.to_vec(), vec![3, 3, 3, 3]));
    assert_eq!(case(WrapSide::Right), (right.to_vec(), vec![4, 4, 4]));
    assert_eq!(case(WrapSide::Largest), (right.to_vec(), vec![4, 4, 4]));
    let both = [(20.0, 36.0), (160.0, 36.0), (20.0, 56.0), (160.0, 56.0)];
    assert_eq!(case(WrapSide::BothSides), (both.to_vec(), vec![3, 4, 3, 2]));
}

#[test]
fn a_line_that_meets_an_object_wrapped_top_and_bottom_goes_below_it() {
    // E-wrap-top-bottom cases 02 and 04: a picture 30 high, 25 below the paragraph's top
    // (20), with 5 pt above and below: its band is from 40 to 80. The first line, from 20
    // to 40, stays above it; the second goes below it, at 80, though there is room beside
    // it; the paragraph after starts below the last line, at 120.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [9.0, 5.0, 9.0, 5.0],
        };
        let object = picture(
            document,
            (60.0, 30.0),
            at(0.0),
            from_paragraph(25.0),
            wrapping,
        );
        vec![
            paragraph(style, vec![object], 20),
            paragraph(style, Vec::new(), 1),
        ]
    });
    let (laid, report) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        lines(page),
        [(20.0, 36.0), (20.0, 96.0), (20.0, 116.0), (20.0, 136.0)]
    );
    assert_eq!(words_per_line(page), [9, 9, 2, 1]);
    let fragments: Vec<(f64, f64)> = page
        .fragments
        .iter()
        .map(|fragment| (fragment.top.0, fragment.height.0))
        .collect();
    assert_eq!(fragments, [(20.0, 100.0), (120.0, 20.0)]);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
}

#[test]
fn a_line_with_too_little_room_beside_an_object_goes_below_it() {
    // A picture 240 wide centred, from 30 to 270, leaves 10 pt on each side, too little
    // for text (`wrap::LEAST_ROOM`, a hypothesis): the first line goes below it, at 50.
    let document = document(|style, document| {
        let center = HorizontalPlacement::Align(AnchorHorizontalAlign::Center);
        let wrapping = Wrapping::square([0.0; 4]);
        let object = picture(
            document,
            (240.0, 30.0),
            center,
            from_paragraph(0.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 10)]
    });
    let (laid, _) = lay(&document);
    assert_eq!(lines(&laid.pages[0]), [(20.0, 66.0), (20.0, 86.0)]);
}

#[test]
fn the_paragraphs_after_a_one_line_anchor_paragraph_wrap_too() {
    // E-wrap-square case 10: the anchor paragraph holds one line, and the lines of the
    // paragraph after it that meet the picture go beside it.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![
            paragraph(style, vec![object], 1),
            paragraph(style, Vec::new(), 20),
        ]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(
        lines(page),
        [
            (130.0, 36.0),
            (130.0, 56.0),
            (130.0, 76.0),
            (20.0, 96.0),
            (20.0, 116.0)
        ]
    );
    assert_eq!(words_per_line(page), [1, 5, 5, 9, 1]);
}

#[test]
fn a_chain_that_moves_takes_the_wrapping_of_its_objects_along() {
    // Six lines fill page 1 down to 140; a paragraph of one line kept with the next anchors
    // a picture wrapped square; the next paragraph, three lines kept together, does not fit
    // under it, so both move to page 2. Going back drops the picture and what it keeps text
    // out of from page 1, and on page 2 the lines of both wrap around it.
    let document = document(|style, document| {
        let mut blocks: Vec<Block> = (0..6).map(|_| paragraph(style, Vec::new(), 1)).collect();
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        blocks.push(
            Paragraph::new(style)
                .with_props(exact().with_keep_next(true))
                .with_inlines([object, words(1, style)])
                .into(),
        );
        blocks.push(
            Paragraph::new(style)
                .with_props(exact().with_keep_lines(true))
                .with_inlines([words(15, style)])
                .into(),
        );
        blocks
    });
    let (laid, _) = lay(&document);
    let pages = &laid.pages;
    assert_eq!(pages.len(), 2);
    let pictures = |page: &Page| {
        page.items
            .iter()
            .filter(|item| matches!(item, DisplayItem::Image(_)))
            .count()
    };
    assert_eq!((pictures(&pages[0]), pictures(&pages[1])), (0, 1));
    assert!(pages[0].exclusions.is_empty());
    assert_eq!(pages[1].exclusions.len(), 1);
    assert_eq!(
        lines(&pages[1]),
        [(130.0, 36.0), (130.0, 56.0), (130.0, 76.0), (20.0, 96.0)]
    );
    assert_eq!(words_per_line(&pages[1]), [1, 5, 5, 5]);
}

#[test]
fn lines_that_go_on_to_the_next_page_are_laid_out_again_for_it() {
    // Four lines fill page 1 down to 100; the next paragraph anchors a picture taller than
    // the rest of the page at its top: its four lines there start at 130 and take 5 words
    // each, and its fifth, 2 words, does not fit. Widow control moves the fourth line on
    // with it, and on page 2, where nothing is beside them, the 7 words left take one line
    // from the margin.
    let document = document(|style, document| {
        let mut blocks: Vec<Block> = (0..4).map(|_| paragraph(style, Vec::new(), 1)).collect();
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 200.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        blocks.push(paragraph(style, vec![object], 22));
        blocks
    });
    let (laid, _) = lay(&document);
    let pages = &laid.pages;
    assert_eq!(pages.len(), 2);
    assert_eq!(
        lines(&pages[0]),
        [
            (20.0, 36.0),
            (20.0, 56.0),
            (20.0, 76.0),
            (20.0, 96.0),
            (130.0, 116.0),
            (130.0, 136.0),
            (130.0, 156.0)
        ]
    );
    assert_eq!(words_per_line(&pages[0]), [1, 1, 1, 1, 5, 5, 5]);
    assert_eq!(lines(&pages[1]), [(20.0, 36.0)]);
    assert_eq!(words_per_line(&pages[1]), [7]);
    assert!(pages[1].exclusions.is_empty());
    let last = pages[1]
        .fragments
        .first()
        .expect("the paragraph's last line");
    assert_eq!((last.paragraph, last.lines.clone()), (4, 3..4));
}

#[test]
fn objects_no_line_meets_leave_the_layout_as_without_wrapping() {
    // A document laid out with pictures that text would wrap around, where none of its
    // lines meets one, is laid out as with pictures that it does not wrap around: one
    // below the text, one in the page's right margin beside the lines, whose band they
    // meet but whose room it leaves as it is.
    let pages = |wrap: Wrap| {
        let document = document(|style, document| {
            let wrapping = Wrapping {
                wrap,
                ..Wrapping::square([10.0, 0.0, 10.0, 0.0])
            };
            let below = picture(
                document,
                (100.0, 20.0),
                at(0.0),
                from_paragraph(100.0),
                wrapping,
            );
            let margin = picture(
                document,
                (10.0, 60.0),
                at(275.0),
                from_paragraph(0.0),
                wrapping,
            );
            vec![
                paragraph(style, vec![below, margin], 20),
                paragraph(style, Vec::new(), 3),
            ]
        });
        lay(&document).0.pages
    };
    // What a page draws, its pictures by place and size: each document numbers its
    // images apart.
    let drawn = |page: &Page| -> Vec<String> {
        page.items
            .iter()
            .map(|item| match item {
                DisplayItem::Image(image) => {
                    format!("{:?} {:?} {:?}", image.at, image.width, image.height)
                }
                other => format!("{other:?}"),
            })
            .collect()
    };
    let (square, none) = (pages(Wrap::Square), pages(Wrap::None));
    assert_eq!(square[0].exclusions.len(), 2);
    assert_eq!(square.len(), none.len());
    for (square, none) in square.iter().zip(&none) {
        assert_eq!(drawn(square), drawn(none));
        assert_eq!(square.fragments, none.fragments);
    }
}

#[test]
fn what_text_does_not_wrap_around_yet_is_reported() {
    // A picture wrapped square in the header; in the body, a paragraph of one line, then
    // one that anchors a picture wrapped tight, whose 30 pt above reach up to that line, and
    // a table beside the picture.
    let document = {
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let wrapping = Wrapping::square([0.0; 4]);
        let logo = picture(
            &mut document,
            (30.0, 10.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let tight = Wrapping {
            wrap: Wrap::Tight,
            ..Wrapping::square([0.0, 30.0, 0.0, 0.0])
        };
        let object = picture(
            &mut document,
            (100.0, 100.0),
            at(0.0),
            from_paragraph(0.0),
            tight,
        );
        let table =
            Table::default()
                .with_grid([Pt(100.0)])
                .with_rows(vec![Row::default().with_cells(vec![
                    Cell::default().with_blocks([paragraph(style, Vec::new(), 1)]),
                ])]);
        let header = Paragraph::new(style).with_inlines([logo, words(1, style)]);
        document.add_section(
            Section::new(setup())
                .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
                .with_blocks(vec![
                    paragraph(style, Vec::new(), 1),
                    paragraph(style, vec![object], 1),
                    table.into(),
                ]),
        );
        document
    };
    let (_, report) = lay(&document);
    let messages = messages(&report);
    for reported in [
        "text does not wrap around the floating objects of headers, footers and notes yet: it \
         runs over or under them",
        "text wrapped tight or through a floating object goes around its frame, not its outline",
        "text above the paragraph that anchors a floating object does not wrap around it yet: \
         it runs over or under it",
        "tables do not wrap around floating objects yet: a table that reaches one runs over or \
         under it",
    ] {
        assert!(messages.iter().any(|m| m == reported), "{messages:?}");
    }
}

#[test]
fn text_wrapped_tight_around_a_wrap_polygon_is_not_reported() {
    use crate::ir::WrapPoint;

    // A picture wrapped tight around a triangle pointing right: the text goes around the
    // triangle, so the report says nothing of the frame; without the polygon it does.
    let lay_tight = |polygon: &[(f64, f64)]| {
        let document = document(|style, document| {
            let tight = Wrapping {
                wrap: Wrap::Tight,
                ..Wrapping::square([9.0, 0.0, 9.0, 0.0])
            };
            let Inline::Anchored(object) = picture(
                document,
                (100.0, 100.0),
                at(0.0),
                from_paragraph(0.0),
                tight,
            ) else {
                panic!("a floating picture");
            };
            let object = (*object).with_wrap_polygon(
                polygon
                    .iter()
                    .map(|&(x, y)| WrapPoint::default().with_x(x).with_y(y)),
            );
            vec![paragraph(style, vec![Inline::anchored(object)], 20)]
        });
        messages(&lay(&document).1)
    };
    let frame = "text wrapped tight or through a floating object goes around its frame, not its \
                 outline";
    let triangle = lay_tight(&[(0.0, 0.0), (0.0, 1.0), (1.0, 0.5), (0.0, 0.0)]);
    assert!(!triangle.iter().any(|m| m == frame), "{triangle:?}");
    let without = lay_tight(&[]);
    assert!(without.iter().any(|m| m == frame), "{without:?}");
}

#[test]
fn laying_paragraphs_out_again_around_objects_is_bounded() {
    use super::{MAX_FRAME_DRAWN, MAX_FRAME_LAID, paginate_wrapping};
    use crate::tables::MAX_TABLE_REDRAWN;

    // E-wrap-square case 01 as above; with less budget than laying its paragraph out again
    // costs, the paragraph's lines stay as first laid out, over the picture, and that is
    // reported; with the cost of one, they go beside it.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 20)]
    });
    let cost = match document.sections().first().and_then(|s| s.blocks().first()) {
        Some(Block::Paragraph(paragraph)) => super::paragraph_cost(&document, paragraph, true),
        _ => panic!("a paragraph"),
    };
    let wrapped = |budget: usize| {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let budgets = (
            (MAX_FRAME_DRAWN, MAX_FRAME_LAID, MAX_TABLE_REDRAWN),
            (budget, 0, 0),
        );
        let laid = paginate_wrapping(&document, (&mut fonts, &mut shaper), 100, budgets, Vec::new)
            .expect("pages");
        let page = laid.sink.first().expect("a page");
        (lines(page), messages(&fonts.into_report()))
    };
    let (over, report) = wrapped(cost - 1);
    assert_eq!(over, [(20.0, 36.0), (20.0, 56.0), (20.0, 76.0)]);
    assert_eq!(
        report,
        [format!(
            "text stops wrapping around floating objects past {} characters and pieces of \
             paragraphs laid out again around them: the lines after stay as first laid out",
            super::MAX_WRAP_LAID
        )]
    );
    let (beside, report) = wrapped(cost);
    assert_eq!(beside.first(), Some(&(130.0, 36.0)));
    assert!(report.is_empty(), "{report:?}");
}

#[test]
fn a_line_laid_out_as_before_once_the_budget_is_spent_is_drawn_on_its_page() {
    use super::{MAX_FRAME_DRAWN, MAX_FRAME_LAID, paginate_wrapping};
    use crate::tables::MAX_TABLE_REDRAWN;

    // #667: a picture of 100 by 300 pt, 30 pt below the top of the paragraph that anchors
    // it, wrapped top and bottom, reaches past the bottom of the page (200 pt). With a wrap
    // budget that lays the paragraph out again once but not twice, a later page's first
    // line kept the room above it from the page before, and was drawn at baseline 346, past
    // the page's edge. It starts at the page's top instead, and every line of every page
    // is on it.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, 300.0),
            at(0.0),
            from_paragraph(30.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 40)]
    });
    let cost = match document.sections().first().and_then(|s| s.blocks().first()) {
        Some(Block::Paragraph(paragraph)) => super::paragraph_cost(&document, paragraph, true),
        _ => panic!("a paragraph"),
    };
    for budget in [cost, 2 * cost - 1] {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let budgets = (
            (MAX_FRAME_DRAWN, MAX_FRAME_LAID, MAX_TABLE_REDRAWN),
            (budget, 0, 0),
        );
        let laid = paginate_wrapping(&document, (&mut fonts, &mut shaper), 100, budgets, Vec::new)
            .expect("pages");
        for (n, page) in laid.sink.iter().enumerate() {
            for (x, baseline) in lines(page) {
                assert!(
                    baseline <= 200.0,
                    "budget {budget}, page {n}: a line at ({x}, {baseline})"
                );
            }
        }
    }
}

/// The test font at 10 pt raised `position` pt, lowered where it is negative.
fn positioned(document: &mut Document, position: f64) -> RunStyleId {
    document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
            .with_position(Pt(position)),
    )
}

/// Where the text of page 2's first line is drawn, its text raised `position` pt: 40 words
/// in lines of exact 20 pt and a picture `height` tall, 30 pt below the top of the
/// paragraph that anchors it, wrapped top and bottom, with a wrap budget that lays the
/// paragraph out once.
fn second_page_once_the_budget_is_spent(height: f64, position: f64) -> Option<f64> {
    use super::{MAX_FRAME_DRAWN, MAX_FRAME_LAID, paginate_wrapping};
    use crate::tables::MAX_TABLE_REDRAWN;

    let document = document(|_, document| {
        let style = positioned(document, position);
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, height),
            at(0.0),
            from_paragraph(30.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 40)]
    });
    let cost = match document.sections().first().and_then(|s| s.blocks().first()) {
        Some(Block::Paragraph(paragraph)) => super::paragraph_cost(&document, paragraph, true),
        _ => panic!("a paragraph"),
    };
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let budgets = (
        (MAX_FRAME_DRAWN, MAX_FRAME_LAID, MAX_TABLE_REDRAWN),
        (cost, 0, 0),
    );
    let laid = paginate_wrapping(&document, (&mut fonts, &mut shaper), 100, budgets, Vec::new)
        .expect("pages");
    laid.sink
        .get(1)
        .and_then(|page| lines(page).first().map(|&(_, baseline)| baseline))
}

#[test]
fn a_line_laid_out_as_before_once_the_budget_is_spent_keeps_its_room_while_its_text_is_on_the_page()
{
    // #667, by the bottom of the glyphs: page 2's first line keeps the room above it from
    // page 1 while its glyphs end on the page: below a picture of 151 pt it is drawn at
    // 197, its glyphs ending at 199.5; of 153 pt they would end at 201.5, and it starts at
    // the page's top.
    let second_page = |height| second_page_once_the_budget_is_spent(height, 0.0);
    assert_eq!(second_page(151.0), Some(197.0));
    assert_eq!(second_page(153.0), Some(36.0));
}

#[test]
fn a_raised_line_laid_out_as_before_once_the_budget_is_spent_is_measured_by_its_glyphs() {
    // #667 by #676's measure: every run of the line is raised 20 pt, so its glyphs end
    // 17.5 pt above its baseline. Below a picture of 160 pt the baseline is at 206, past
    // the page's edge at 200, but the text is drawn at 186 and ends at 188.5: the line
    // keeps its room. Below one of 171 pt the text is drawn at 197 and ends at 199.5; of
    // 173 pt it would end at 201.5, and the line starts at the page's top.
    let second_page = |height| second_page_once_the_budget_is_spent(height, 20.0);
    assert_eq!(second_page(160.0), Some(186.0));
    assert_eq!(second_page(171.0), Some(197.0));
    assert_eq!(second_page(173.0), Some(16.0));
}

#[test]
fn text_wraps_around_the_first_objects_of_a_page_only() {
    use crate::wrap::MAX_EXCLUSIONS;

    // More pictures wrapped square than text goes around, in the page's left margin,
    // where they leave the lines their room: only the first are kept, and that is
    // reported.
    let document = document(|style, document| {
        let objects = (0..=MAX_EXCLUSIONS)
            .map(|_| {
                let wrapping = Wrapping::square([0.0; 4]);
                picture(
                    document,
                    (5.0, 30.0),
                    at(-15.0),
                    from_paragraph(0.0),
                    wrapping,
                )
            })
            .collect();
        vec![paragraph(style, objects, 20)]
    });
    let (laid, report) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(page.exclusions.len(), MAX_EXCLUSIONS);
    assert_eq!(lines(page), [(20.0, 36.0), (20.0, 56.0), (20.0, 76.0)]);
    assert_eq!(
        messages(&report),
        [format!(
            "text wraps around the first {MAX_EXCLUSIONS} floating objects of a page only: it \
             runs over or under the others"
        )]
    );
}

#[test]
fn links_and_bookmarks_on_a_line_below_an_object_are_where_its_text_is() {
    use crate::ir::LinkTarget;

    // The picture of the test above, wrapped top and bottom with its band from 40 to 80:
    // the first line, 9 words, stays above it; the second, which starts with a bookmark
    // and two linked words, goes below it, at 80. The link's box is that line's own, from
    // 80 to 100, around its baseline at 96, and the bookmark marks its start edge and top.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [9.0, 5.0, 9.0, 5.0],
        };
        let object = picture(
            document,
            (60.0, 30.0),
            at(0.0),
            from_paragraph(25.0),
            wrapping,
        );
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    object,
                    Inline::text(["AAAA"; 9].join(" ") + " ", style),
                    Inline::bookmark("Below"),
                    Inline::link_start(LinkTarget::Uri("https://example.com/".into())),
                    words(2, style),
                    Inline::link_end(),
                    Inline::text(" AAAA", style),
                ])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(lines(page), [(20.0, 36.0), (20.0, 96.0)]);
    let marks: Vec<String> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Link {
                at, width, height, ..
            } => Some(format!(
                "link {} {} {} {}",
                at.x.0, at.y.0, width.0, height.0
            )),
            DisplayItem::Destination { at, name } => {
                Some(format!("bookmark {name} {} {}", at.x.0, at.y.0))
            }
            _ => None,
        })
        .collect();
    assert_eq!(marks, ["bookmark Below 20 80", "link 20 80 50.5 20"]);
}

#[test]
fn a_line_beside_an_object_with_room_on_both_sides_takes_both() {
    // E-wrap-square case 03: a picture centred between the margins, at its paragraph's
    // top; each line beside it has a part on its left, from the margin, and one on its
    // right, its distance past it, at the same height. The text fills the left part, goes
    // on in the right one and on to the next line's left part: the fourth and seventh
    // words, `ÁÁÁÁ`, start the first line's right part and the second line's left part.
    // Three lines from 20, 40 and 60 meet the picture's band, to 70; the 7 words left
    // take the line from 80, and the next paragraph starts below it.
    let document = document(|style, document| {
        let object = centred(document);
        let words: Vec<&str> = (1..=25)
            .map(|word| {
                if word == 4 || word == 7 {
                    "ÁÁÁÁ"
                } else {
                    "AAAA"
                }
            })
            .collect();
        let text = Inline::text(words.join(" "), style);
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([object, text])
                .into(),
            paragraph(style, Vec::new(), 1),
        ]
    });
    let (laid, report) = lay(&document);
    let page = &laid.pages[0];
    let three = |first: &str| format!("{first} AAAA AAAA");
    assert_eq!(
        parts(page),
        [
            (20.0, 36.0, three("AAAA")),
            (190.0, 36.0, three("ÁÁÁÁ")),
            (20.0, 56.0, three("ÁÁÁÁ")),
            (190.0, 56.0, three("AAAA")),
            (20.0, 76.0, three("AAAA")),
            (190.0, 76.0, three("AAAA")),
            (20.0, 96.0, ["AAAA"; 7].join(" ")),
            (20.0, 116.0, "AAAA".to_owned()),
        ]
    );
    // The three lines in parts and the one after them, then the next paragraph.
    let fragments: Vec<(usize, f64, f64)> = page
        .fragments
        .iter()
        .map(|fragment| (fragment.lines.len(), fragment.top.0, fragment.height.0))
        .collect();
    assert_eq!(fragments, [(4, 20.0, 80.0), (1, 100.0, 20.0)]);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
}

#[test]
fn a_line_beside_an_object_ends_in_the_part_its_paragraph_or_a_break_ends_in() {
    // The paragraph's end in the left part of a line beside the centred picture leaves its
    // right part empty: the next paragraph starts on the line below, in its left part.
    let document = document(|style, document| {
        let object = centred(document);
        vec![
            paragraph(style, vec![object], 2),
            paragraph(style, Vec::new(), 4),
        ]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    let starts = |parts: &[(f64, f64, String)]| -> Vec<(f64, f64)> {
        parts.iter().map(|part| (part.0, part.1)).collect()
    };
    let parts = parts(page);
    assert_eq!(starts(&parts), [(20.0, 36.0), (20.0, 56.0), (190.0, 56.0)]);
    assert_eq!(words_per_part(&parts), [2, 3, 1]);

    // So does a line break: the text after it starts the next line.
    let document = self::document(|style, document| {
        let object = centred(document);
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    object,
                    words(1, style),
                    Inline::line_break(crate::ir::BreakClear::None, style),
                    words(4, style),
                ])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let parts = self::parts(&laid.pages[0]);
    assert_eq!(starts(&parts), [(20.0, 36.0), (20.0, 56.0), (190.0, 56.0)]);
    assert_eq!(words_per_part(&parts), [1, 3, 1]);
}

#[test]
fn a_line_with_room_on_one_side_only_is_laid_out_as_in_that_room() {
    // E-wrap-square case 01: a picture taller than the paragraph at the margin, 10 pt
    // from the text, leaves its lines room on their right only, from 130: they are drawn
    // as those of the paragraph without it, indented by 110 pt, in single lines too.
    let glyphs = |with_picture: bool| {
        let document = document(|style, document| {
            let mut inlines = Vec::new();
            let mut props = ParagraphProps::default()
                .with_spacing(Spacing::default().with_before(Pt(0.0)).with_after(Pt(0.0)));
            if with_picture {
                let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
                inlines.push(picture(
                    document,
                    (100.0, 150.0),
                    at(0.0),
                    from_paragraph(0.0),
                    wrapping,
                ));
            } else {
                props = props.with_indent(crate::ir::Indent::default().with_start(Pt(110.0)));
            }
            inlines.push(words(20, style));
            vec![
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines(inlines)
                    .into(),
            ]
        });
        let (laid, _) = lay(&document);
        let page = &laid.pages[0];
        let glyphs: Vec<DisplayItem> = page
            .items
            .iter()
            .filter(|item| matches!(item, DisplayItem::Glyphs(_)))
            .cloned()
            .collect();
        let heights: Vec<f64> = page.fragments.iter().map(|f| f.height.0).collect();
        (glyphs, heights, words_per_line(page))
    };
    let (beside, indented) = (glyphs(true), glyphs(false));
    assert_eq!(beside.2, [5, 5, 5, 5]);
    assert_eq!(beside, indented);
}

#[test]
fn widow_control_counts_a_line_in_parts_as_one_line() {
    // Four lines fill page 1 down to 100; the next paragraph anchors the centred picture,
    // 200 pt tall, at its top: its four lines there take 3 words on each side, and its
    // fifth, 2 words, does not fit. Widow control moves the fourth line, both its parts,
    // on with it; on page 2, where nothing is beside them, the 8 words left take one line.
    let document = document(|style, document| {
        let mut blocks: Vec<Block> = (0..4).map(|_| paragraph(style, Vec::new(), 1)).collect();
        let center = HorizontalPlacement::Align(AnchorHorizontalAlign::Center);
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (60.0, 200.0),
            center,
            from_paragraph(0.0),
            wrapping,
        );
        blocks.push(paragraph(style, vec![object], 26));
        blocks
    });
    let (laid, _) = lay(&document);
    let pages = &laid.pages;
    assert_eq!(pages.len(), 2);
    let first = parts(&pages[0]);
    let starts: Vec<(f64, f64)> = first.iter().map(|part| (part.0, part.1)).collect();
    assert_eq!(
        starts,
        [
            (20.0, 36.0),
            (20.0, 56.0),
            (20.0, 76.0),
            (20.0, 96.0),
            (20.0, 116.0),
            (190.0, 116.0),
            (20.0, 136.0),
            (190.0, 136.0),
            (20.0, 156.0),
            (190.0, 156.0)
        ]
    );
    assert_eq!(words_per_part(&first), [1, 1, 1, 1, 3, 3, 3, 3, 3, 3]);
    assert_eq!(words_per_line(&pages[1]), [8]);
    let last = pages[1]
        .fragments
        .first()
        .expect("the paragraph's last line");
    assert_eq!((last.paragraph, last.lines.clone()), (4, 3..4));
}

#[test]
fn a_link_takes_a_box_on_each_part_of_a_line_it_spans() {
    use crate::ir::LinkTarget;

    // The third and fourth words of a paragraph beside the centred picture are a link:
    // the third ends the first line's left part, at 73 to 97, the fourth starts its right
    // part, at 190 to 214; the link takes a box on each, the line's height, and none over
    // the picture between them.
    let document = document(|style, document| {
        let object = centred(document);
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    object,
                    Inline::text("AAAA AAAA ", style),
                    Inline::link_start(LinkTarget::Uri("https://example.com/".into())),
                    words(2, style),
                    Inline::link_end(),
                    Inline::text(" AAAA", style),
                ])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    let parts = parts(page);
    assert_eq!(words_per_part(&parts), [3, 2]);
    let links: Vec<(f64, f64, f64, f64)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Link {
                at, width, height, ..
            } => Some((at.x.0, at.y.0, width.0, height.0)),
            _ => None,
        })
        .collect();
    assert_eq!(links, [(73.0, 20.0, 24.0, 20.0), (190.0, 20.0, 24.0, 20.0)]);
}

#[test]
fn a_line_beside_several_objects_takes_every_part_they_leave_it() {
    // Two pictures 30 wide, from 90 to 120 and from 180 to 210, with no distances, leave
    // the lines beside them three parts, from 20, 120 and 210, of 70, 60 and 70 pt: 2 words
    // each, filled from left to right.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([0.0; 4]);
        let first = picture(
            document,
            (30.0, 50.0),
            at(70.0),
            from_paragraph(0.0),
            wrapping,
        );
        let second = picture(
            document,
            (30.0, 50.0),
            at(160.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![paragraph(style, vec![first, second], 12)]
    });
    let (laid, report) = lay(&document);
    let parts = parts(&laid.pages[0]);
    let starts: Vec<(f64, f64)> = parts.iter().map(|part| (part.0, part.1)).collect();
    assert_eq!(
        starts,
        [
            (20.0, 36.0),
            (120.0, 36.0),
            (210.0, 36.0),
            (20.0, 56.0),
            (120.0, 56.0),
            (210.0, 56.0)
        ]
    );
    assert_eq!(words_per_part(&parts), [2; 6]);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
}

#[test]
fn a_part_too_narrow_for_the_word_or_object_that_would_start_it_stays_empty() {
    use crate::ir::InlineObject;

    // The review of #656: a picture 60 by 160 at 20 pt from the margin, from 40 to 100
    // across, with no distances, leaves the lines beside it a part of 20 pt on its left and
    // one of 180 on its right. The left part holds neither the word `AAAA`, 24 pt, nor an
    // inline picture 50 wide: it stays empty, and the word, or the picture, starts the
    // right part whole, at 100, not over the floating picture, with nothing reported. The
    // picture first in the second paragraph, or after the anchor in the first, is drawn
    // there alike: the anchor, which takes no room, does not keep the picture in the left
    // part. The right part takes the picture and 5 words, up to 280; the sixth word goes on
    // the next line's right part.
    let inline = |document: &mut Document| {
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        Inline::Object(InlineObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(10.0)),
        ))
    };
    let floating = |document: &mut Document| {
        picture(
            document,
            (60.0, 160.0),
            at(20.0),
            from_paragraph(0.0),
            Wrapping::square([0.0; 4]),
        )
    };
    let after_a_word = document(|style, document| {
        let object = floating(document);
        let picture = inline(document);
        vec![
            paragraph(style, vec![object], 1),
            paragraph(style, vec![picture], 6),
        ]
    });
    let after_the_anchor = document(|style, document| {
        let object = floating(document);
        let picture = inline(document);
        vec![paragraph(style, vec![object, picture], 6)]
    });
    let images = |page: &Page| -> Vec<(f64, f64, f64)> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image(image) => Some((image.at.x.0, image.at.y.0, image.width.0)),
                _ => None,
            })
            .collect()
    };
    let five = ["AAAA"; 5].join(" ");
    for (document, parts_drawn, picture_at) in [
        (
            after_a_word,
            vec![
                (100.0, 36.0, "AAAA".to_owned()),
                (150.0, 56.0, five.clone()),
                (100.0, 76.0, "AAAA".to_owned()),
            ],
            46.0,
        ),
        (
            after_the_anchor,
            vec![
                (150.0, 36.0, five.clone()),
                (100.0, 56.0, "AAAA".to_owned()),
            ],
            26.0,
        ),
    ] {
        let (laid, report) = lay(&document);
        let page = &laid.pages[0];
        assert_eq!(parts(page), parts_drawn);
        let mut images = images(page);
        images.sort_by(|a, b| a.2.total_cmp(&b.2));
        // The inline picture standing on its line's baseline, then the floating one.
        assert_eq!(images, [(100.0, picture_at, 50.0), (40.0, 20.0, 60.0)]);
        assert!(messages(&report).is_empty(), "{:?}", messages(&report));
    }
}

#[test]
fn automatic_hyphenation_is_reported_where_a_line_wraps_from_part_to_part() {
    use crate::ir::{DocumentSettings, Hyphenation};

    // Five words fit on one line of the column, but beside the centred picture the line
    // wraps from its left part, 3 words, to its right part, where the paragraph ends: a
    // document that turns automatic hyphenation on gets the report.
    let settings =
        DocumentSettings::default().with_hyphenation(Hyphenation::default().with_auto(true));
    let mut document = Document::new(settings);
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let object = centred(&mut document);
    let block = paragraph(style, vec![object], 5);
    document.add_section(Section::new(setup()).with_blocks(vec![block]));
    let (laid, report) = lay(&document);
    assert_eq!(words_per_part(&parts(&laid.pages[0])), [3, 2]);
    assert_eq!(
        messages(&report),
        ["automatic hyphenation is not done: words are not hyphenated at the ends of lines"]
    );
}

#[test]
fn automatic_hyphenation_is_reported_where_a_line_skips_a_part_too_narrow_for_its_text() {
    use crate::ir::{DocumentSettings, Hyphenation};

    // A picture 60 by 50 at 20 pt from the margin, wrapped square with no distances: the
    // room beside it is from 20 to 40, 20 pt, and from 100 to 280, which takes 6 words. A
    // word, 24 pt, does not fit the left part: a paragraph of one word, or of six, leaves it
    // empty and is one line in the right part, which wraps from the left part, where Word
    // would hyphenate (#671). A word of 18 pt fits the left part, where the paragraph ends:
    // its line does not wrap, the right part left empty.
    let make = |text: String| {
        let settings =
            DocumentSettings::default().with_hyphenation(Hyphenation::default().with_auto(true));
        let mut document = Document::new(settings);
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let object = picture(
            &mut document,
            (60.0, 50.0),
            at(20.0),
            from_paragraph(0.0),
            Wrapping::square([0.0; 4]),
        );
        let block = Paragraph::new(style)
            .with_props(exact())
            .with_inlines([object, Inline::text(text, style)])
            .into();
        document.add_section(Section::new(setup()).with_blocks(vec![block]));
        document
    };
    let hyphenation = "automatic hyphenation is not done: words are not hyphenated at the ends \
                       of lines";
    for count in [1, 6] {
        let (laid, report) = lay(&make(vec!["AAAA"; count].join(" ")));
        let parts = parts(&laid.pages[0]);
        assert_eq!(parts.iter().map(|part| part.0).collect::<Vec<_>>(), [100.0]);
        assert_eq!(words_per_part(&parts), [count]);
        assert_eq!(messages(&report), [hyphenation]);
    }
    let (laid, report) = lay(&make("AAA".to_owned()));
    assert_eq!(parts(&laid.pages[0]), [(20.0, 36.0, "AAA".to_owned())]);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
}

#[test]
fn objects_whose_effects_take_more_than_their_frames_keep_the_room_beside_them_small() {
    use crate::wrap::MAX_EXCLUSIONS;

    // As many pictures as a page wraps around, each 10 pt wide at 100 pt from the margin,
    // from 120 to 130, 50 high, with effects of -20 pt at the left and right, which take
    // more than its frame: each keeps text out of an empty band at its middle, 125. The
    // lines beside them take both sides of it, 4 words from the margin and 5 from 125, 9 as
    // in the column, and the room beside them stays two parts, not one for each way of
    // taking a side of each.
    let document = document(|style, document| {
        let objects = (0..MAX_EXCLUSIONS)
            .map(|_| {
                let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
                Inline::anchored(
                    AnchoredObject::new(
                        ObjectContent::Picture(Picture::new(image)),
                        Size::new(Pt(10.0), Pt(50.0)),
                        HorizontalAnchor::default()
                            .with_relative_to(HorizontalReference::Margin)
                            .with_placement(at(100.0)),
                        VerticalAnchor::default()
                            .with_relative_to(VerticalReference::Paragraph)
                            .with_placement(VerticalPlacement::Offset(Pt(0.0))),
                    )
                    .with_wrap(Wrap::Square)
                    .with_effect_extent(
                        Insets::default().with_left(Pt(-20.0)).with_right(Pt(-20.0)),
                    ),
                )
            })
            .collect();
        vec![paragraph(style, objects, 200)]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(page.exclusions.len(), MAX_EXCLUSIONS);
    assert!(
        page.exclusions
            .iter()
            .all(|exclusion| (exclusion.left, exclusion.right) == (125.0, 125.0))
    );
    // The parts of a line touch at the band, so they show in where its words start: the
    // fifth at 125, where the part right of the band starts, not at 126.
    let mut clusters: Vec<(f64, &str)> = Vec::new();
    for item in page.items.iter().skip(page.frame_items) {
        let DisplayItem::Glyphs(run) = item else {
            continue;
        };
        if (run.origin.y.0 - 36.0).abs() < 1e-9 {
            for cluster in &run.clusters {
                let x = run.origin.x.0 + cluster.glyphs.first().map_or(0.0, |glyph| glyph.x.0);
                clusters.push((x, &cluster.text));
            }
        }
    }
    clusters.sort_by(|a, b| a.0.total_cmp(&b.0));
    let starts: Vec<f64> = clusters
        .iter()
        .enumerate()
        .filter(|&(index, &(_, text))| {
            text != " " && (index == 0 || clusters.get(index - 1).is_some_and(|c| c.1 == " "))
        })
        .map(|(_, &(x, _))| x)
        .collect();
    assert_eq!(
        starts,
        [20.0, 46.5, 73.0, 99.5, 125.0, 151.5, 178.0, 204.5, 231.0]
    );
    assert_eq!(words_per_line(page).get(..4), Some(&[9, 9, 9, 9][..]));
}

#[test]
fn lines_go_around_the_objects_that_their_page_draws_only() {
    // Twelve lines of 9 words, the last of which anchors a picture: page 1 takes 8 lines,
    // and the picture goes on to page 2 with its line, where it is drawn. Page 1's lines go
    // around nothing; page 2's first three go around the picture, at the paragraph's top
    // there, 5 words each, and the 21 words left take three lines from the margin.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([words(108, style), Inline::text(" ", style), object])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let pages = &laid.pages;
    assert_eq!(pages.len(), 2);
    let pictures = |page: &Page| -> Vec<(f64, f64)> {
        page.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image(image) => Some((image.at.x.0, image.at.y.0)),
                _ => None,
            })
            .collect()
    };
    assert!(pictures(&pages[0]).is_empty());
    assert!(pages[0].exclusions.is_empty());
    assert_eq!(words_per_line(&pages[0]), [9; 8]);
    assert!(lines(&pages[0]).iter().all(|&(x, _)| x == 20.0));
    assert_eq!(pictures(&pages[1]), [(20.0, 20.0)]);
    assert_eq!(
        lines(&pages[1]),
        [
            (130.0, 36.0),
            (130.0, 56.0),
            (130.0, 76.0),
            (20.0, 96.0),
            (20.0, 116.0),
            (20.0, 136.0)
        ]
    );
    assert_eq!(words_per_line(&pages[1]), [5, 5, 5, 9, 9, 3]);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
}

#[test]
fn a_line_whose_object_takes_the_whole_body_goes_below_it_on_the_page_that_draws_it() {
    // A paragraph of one line, then one of 120 words that anchors, after its 20th word, in
    // its third line, a picture as large as the body, wrapped top and bottom, placed from
    // the margin. Page 1 takes the second paragraph's first two lines, from the margin, as
    // the picture goes on with its line: its line starts page 2, which draws the picture,
    // and goes below it, past the body, which is reported. The rest goes on from page 3 on,
    // from the margin, around nothing.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, 160.0),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        vec![
            paragraph(style, Vec::new(), 1),
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    words(20, style),
                    object,
                    Inline::text(" ", style),
                    words(100, style),
                ])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let pages = &laid.pages;
    let drawn: Vec<usize> = pages
        .iter()
        .map(|page| {
            page.items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count()
        })
        .collect();
    assert_eq!(drawn, [0, 1, 0, 0]);
    assert_eq!(lines(&pages[0]), [(20.0, 36.0), (20.0, 56.0), (20.0, 76.0)]);
    assert_eq!(words_per_line(&pages[0]), [1, 9, 9]);
    assert_eq!(lines(&pages[1]), [(20.0, 196.0)]);
    assert_eq!(words_per_line(&pages[2]), [9; 8]);
    assert_eq!(words_per_line(&pages[3]), [9, 9, 3]);
    assert!(pages[2].exclusions.is_empty() && pages[3].exclusions.is_empty());
    let messages = messages(&report);
    assert!(
        messages
            .iter()
            .any(|m| m == "a line is taller than the body of its page"),
        "{messages:?}"
    );
}

#[test]
fn a_line_that_going_below_an_object_would_take_past_the_page_s_edge_runs_over_it() {
    // #655: a picture 100 by 300 at the margin, 10 pt below the top of the paragraph that
    // anchors it, wrapped top and bottom, reaches past the bottom of the page (200 pt). On
    // the page that draws it, a bare page, its paragraph's first line would go below it, to
    // a top of 330 pt, where no page shows it. The paragraph is laid out again without going
    // around it: its lines run over it from the body's top, on the page, which is reported.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, 300.0),
            at(0.0),
            from_paragraph(10.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 20)]
    });
    let (laid, report) = lay(&document);
    let pages = &laid.pages;
    let drawn: Vec<usize> = pages
        .iter()
        .map(|page| {
            page.items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count()
        })
        .collect();
    assert_eq!(drawn.first(), Some(&1));
    // Every line on a page, its baseline within the page's height.
    for (n, page) in pages.iter().enumerate() {
        for (x, baseline) in lines(page) {
            assert!(baseline <= 200.0, "page {n}: a line at ({x}, {baseline})");
        }
    }
    assert_eq!(lines(&pages[0]).first(), Some(&(20.0, 36.0)));
    let messages = messages(&report);
    assert!(
        messages.iter().any(|m| m
            == "a line does not go around a floating object it holds where going below it \
                would take the line past the bottom of its page: it runs over or under it"),
        "{messages:?}"
    );
}

#[test]
fn a_paragraph_whose_object_would_take_its_line_past_the_page_goes_to_a_bare_page_first() {
    // As above, after a paragraph of one line: on page 1, which holds that line, the
    // second paragraph's first line, below the picture, does not fit, so the paragraph goes
    // to page 2 with its picture, and only there, on a bare page, its lines run over it.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, 300.0),
            at(0.0),
            from_paragraph(10.0),
            wrapping,
        );
        vec![
            paragraph(style, Vec::new(), 1),
            paragraph(style, vec![object], 20),
        ]
    });
    let (laid, _) = lay(&document);
    let pages = &laid.pages;
    let drawn: Vec<usize> = pages
        .iter()
        .map(|page| {
            page.items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count()
        })
        .collect();
    assert_eq!(drawn.get(..2), Some(&[0, 1][..]));
    assert_eq!(lines(&pages[0]), [(20.0, 36.0)]);
    assert_eq!(lines(&pages[1]).first(), Some(&(20.0, 36.0)));
}

#[test]
fn a_line_whose_text_ends_on_the_page_goes_below_the_object_whatever_its_spacing_below() {
    // From the review of #665: triple spacing, a picture of 260 by 146 pt from the margin,
    // wrapped top and bottom. The first line's text goes below the picture and ends on the
    // page, though the room below it in its spacing passes the page's edge: the line goes
    // below the picture, its baseline at 175, and nothing is said of going over it.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, 146.0),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        vec![
            Paragraph::new(style)
                .with_props(
                    ParagraphProps::default().with_spacing(
                        Spacing::default()
                            .with_line(LineSpacing::Multiple(3.0))
                            .with_before(Pt(0.0))
                            .with_after(Pt(0.0)),
                    ),
                )
                .with_inlines([object, words(30, style)])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let first = lines(&laid.pages[0]);
    assert!(
        first
            .first()
            .is_some_and(|&(_, baseline)| (baseline - 175.0).abs() < 0.01),
        "{first:?}"
    );
    let messages = messages(&report);
    assert!(
        !messages
            .iter()
            .any(|m| m.contains("going below it would take the line past the bottom")),
        "{messages:?}"
    );
}

#[test]
fn a_line_whose_text_would_end_just_past_the_page_s_edge_runs_over_the_object() {
    // A picture of 260 by 165 pt from the margin, wrapped top and bottom: below it, the first
    // line of exact 20 pt would end at 205, 5 pt past the page's edge at 200. It runs over the
    // picture instead, on the page.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, 165.0),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 20)]
    });
    let (laid, report) = lay(&document);
    let first = lines(&laid.pages[0]);
    assert_eq!(first.first(), Some(&(20.0, 36.0)), "{first:?}");
    let messages = messages(&report);
    assert!(
        messages
            .iter()
            .any(|m| m.contains("going below it would take the line past the bottom")),
        "{messages:?}"
    );
}

/// A picture of 260 by `height` pt from the margin, wrapped top and bottom, at the start of a
/// paragraph of 30 words in lines of exact `line` pt: the baselines of page 1's lines, and
/// whether the report says that a line runs over an object it would go below past the page.
/// Each line's text ends on the page, below the picture or over it, and the report says
/// nothing of text past the page's edge (#677).
fn below_a_picture(height: f64, line: f64) -> (Vec<f64>, bool) {
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, height),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        vec![
            Paragraph::new(style)
                .with_props(
                    ParagraphProps::default().with_spacing(
                        Spacing::default()
                            .with_line(LineSpacing::Exact(Pt(line)))
                            .with_before(Pt(0.0))
                            .with_after(Pt(0.0)),
                    ),
                )
                .with_inlines([object, words(30, style)])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let baselines = lines(&laid.pages[0]).iter().map(|&(_, y)| y).collect();
    let over = messages(&report)
        .iter()
        .any(|m| m.contains("going below it would take the line past the bottom"));
    assert_eq!(text_past_page(&report), Vec::<String>::new(), "{height}");
    (baselines, over)
}

/// The list label of a paragraph, if any, and what its words follow.
type Before = (Option<ListItem>, Vec<Inline>);

/// The baseline of the first line of 30 words in `run` below a picture `height` tall and as
/// wide as the column, from the margin's top, with `spacing`, and whether the line was
/// moved over the picture because going below it would take it past the page. `make` gives
/// the paragraph its list label, if any, and what the words follow, from the style of
/// `run` and that of the test font at 10 pt; its tab stops are at 50 pt, and at 100 pt with
/// a dot leader. Each line's text ends on the page, below the picture or over it, and the
/// report says nothing of text past the page's edge (#677).
fn styled_below_a_picture(
    height: f64,
    spacing: LineSpacing,
    run: RunStyle,
    make: impl FnOnce(&mut Document, RunStyleId, RunStyleId) -> Before,
) -> (f64, bool) {
    let document = document(|plain, document| {
        let style = document.add_run_style(run);
        let (label, before) = make(document, style, plain);
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, height),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        let stop = |at| TabStop::default().with_position(Pt(at));
        vec![
            Paragraph::new(style)
                .with_list(label)
                .with_props(
                    ParagraphProps::default()
                        .with_spacing(
                            Spacing::default()
                                .with_line(spacing)
                                .with_before(Pt(0.0))
                                .with_after(Pt(0.0)),
                        )
                        .with_tabs([stop(50.0), stop(100.0).with_leader(TabLeader::Dot)]),
                )
                .with_inlines([object].into_iter().chain(before).chain([words(30, style)]))
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let first = lines(&laid.pages[0]).first().map_or(f64::NAN, |&(_, y)| y);
    let over = messages(&report)
        .iter()
        .any(|m| m.contains("going below it would take the line past the bottom"));
    assert_eq!(text_past_page(&report), Vec::<String>::new(), "{height}");
    (first, over)
}

#[test]
fn a_raised_line_whose_glyphs_end_on_the_page_goes_below_the_object() {
    // #676: the depth of a line's glyphs below its baseline, not its descent, which never
    // goes above the baseline, tells whether its text ends on the page. Text raised 20 pt,
    // single spacing (its glyphs 2.5 pt deep): below a picture of 160 pt the first line's
    // text is drawn at 189 and goes below it; of 168 pt, at 197, ending at 199.5, on the
    // page; of 170 pt it would end at 201.5, and the line runs over the picture.
    let run = || {
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
    };
    let raised = |height| {
        let run = run().with_position(Pt(20.0));
        styled_below_a_picture(height, LineSpacing::Multiple(1.0), run, |_, _, _| {
            (None, Vec::new())
        })
    };
    assert_eq!(raised(160.0), (189.0, false));
    assert_eq!(raised(168.0), (197.0, false));
    assert_eq!(raised(170.0), (29.0, true));
    // Superscripts, drawn at 6 pt, the size the test font recommends, and 3.5 pt higher, with
    // exact spacing of 20 pt: below a picture of 165.5 pt their glyphs, 1.5 pt deep, end at
    // 199.5, on the page; of 166.5 pt past it.
    let superscript = |height| {
        let run = run().with_vertical(crate::ir::VerticalPosition::Superscript);
        styled_below_a_picture(height, LineSpacing::Exact(Pt(20.0)), run, |_, _, _| {
            (None, Vec::new())
        })
    };
    assert_eq!(superscript(165.5), (198.0, false));
    assert_eq!(superscript(166.5), (32.5, true));
}

#[test]
fn what_else_a_raised_line_draws_is_measured_and_what_draws_nothing_is_not() {
    use crate::ir::{Level, LevelTextPart, ListDefinition, ListInstance, Note, NoteKind};

    // The text of the test above, raised 20 pt, below a picture `height` tall, after
    // something of the size and font of the text that is not raised, on the line's
    // baseline: 209 below a picture of 160 pt, past the page's edge at 200, so the line
    // runs over the picture where that draws, and goes below it, the text drawn at 189,
    // where it does not (#676).
    let raised = |height, make: &dyn Fn(&mut Document, RunStyleId, RunStyleId) -> Before| {
        let run = RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
            .with_position(Pt(20.0));
        styled_below_a_picture(height, LineSpacing::Multiple(1.0), run, make)
    };
    let (below, over) = ((189.0, false), (29.0, true));
    // An inline picture stands on the baseline.
    let small = |document: &mut Document, _, _| {
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = ObjectContent::Picture(Picture::new(image));
        let small = crate::ir::InlineObject::new(picture, Size::new(Pt(5.0), Pt(5.0)));
        (None, vec![Inline::Object(small)])
    };
    assert_eq!(raised(160.0, &small), over);
    // A tab without a leader, to the stop at 50 pt, draws nothing, in either style.
    assert_eq!(
        raised(160.0, &|_, up, _| (None, vec![Inline::tab(up)])),
        below
    );
    let plain_tab = |_: &mut Document, _, plain| (None, vec![Inline::tab(plain)]);
    assert_eq!(raised(160.0, &plain_tab), below);
    // A second one, to the stop at 100 pt, has a leader, raised as its style is.
    let up_leader = |_: &mut Document, up, _| (None, vec![Inline::tab(up); 2]);
    assert_eq!(raised(160.0, &up_leader), below);
    let plain_leader = |_: &mut Document, _, plain| (None, vec![Inline::tab(plain); 2]);
    assert_eq!(raised(160.0, &plain_leader), over);
    // The mark of a note's reference draws nothing: here of an endnote with a mark of its
    // own, whose text is not laid out.
    let note = |document: &mut Document, _, plain| {
        let note = document.add_note(Note::new(NoteKind::Endnote, []));
        (None, vec![Inline::note_reference(note, true, plain)])
    };
    assert_eq!(raised(160.0, &note), below);
    // A list label is drawn on the baseline, 2.5 pt deep as text of its size, though it
    // adds no descent to the line: below a picture of 148 pt it ends at 199.5, the text
    // drawn at 177, and of 150 pt it would end at 201.5.
    let label = |document: &mut Document, _, plain| {
        let level = Level::default().with_text([LevelTextPart::Literal("A".into())]);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        (Some(ListItem::new(instance, 0, plain)), Vec::new())
    };
    assert_eq!(raised(148.0, &label), (177.0, false));
    assert_eq!(raised(150.0, &label), over);
}

#[test]
fn a_line_of_an_inline_object_alone_is_measured_by_the_object_not_the_mark() {
    use crate::ir::{InlineObject, Shape, ShapeGeometry};
    // An inline object 5 pt wide alone in its paragraph, in a line as tall as the mark's
    // (11.5 pt, its baseline 9 pt below its top), below a picture as wide as the column
    // that wraps top and bottom. The mark draws nothing, so the line's lowest point is the
    // bottom of the inline object (#676). A rule 1.5 pt high stands on the baseline: below a
    // picture of 170 pt it ends at 199, on the page, though the mark's descent would end at
    // 201.5; of 172 pt it would end at 201, and the line runs over the picture. A picture
    // 5 pt high stands at the bottom of the line (#802): below one of 168 pt it ends at
    // 199.5; of 170 pt it would end at 201.5.
    let below = |rule: bool, height| {
        let document = document(|style, document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let small = if rule {
                let shape = Shape::new(ShapeGeometry::Rectangle).with_fill(Some(Color::BLACK));
                InlineObject::new(ObjectContent::Shape(shape), Size::new(Pt(5.0), Pt(1.5)))
            } else {
                let picture = ObjectContent::Picture(Picture::new(image));
                InlineObject::new(picture, Size::new(Pt(5.0), Pt(5.0)))
            };
            let wrapping = Wrapping {
                wrap: Wrap::TopAndBottom,
                side: WrapSide::BothSides,
                distances: [0.0; 4],
            };
            let object = picture(
                document,
                (260.0, height),
                at(0.0),
                (VerticalReference::Margin, 0.0),
                wrapping,
            );
            let props = ParagraphProps::default().with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Multiple(1.0))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            );
            vec![
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines([object, Inline::Object(small)])
                    .into(),
            ]
        });
        let (laid, report) = lay(&document);
        let bottoms: Vec<f64> = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image(image) if image.width == Pt(5.0) => {
                    Some(image.at.y.0 + image.height.0)
                }
                DisplayItem::Rect { at, height, .. } => Some(at.y.0 + height.0),
                _ => None,
            })
            .collect();
        let over = messages(&report)
            .iter()
            .any(|m| m.contains("going below it would take the line past the bottom"));
        (bottoms, over)
    };
    assert_eq!(below(true, 170.0), (vec![199.0], false));
    assert_eq!(below(true, 172.0), (vec![29.0], true));
    assert_eq!(below(false, 168.0), (vec![199.5], false));
    assert_eq!(below(false, 170.0), (vec![31.5], true));
}

#[test]
fn a_line_of_exact_spacing_whose_glyphs_end_on_the_page_goes_below_the_object() {
    // From the re-check of #665: lines of exact 40 pt below a picture of 141 pt. The first
    // line's box passes the page's edge, but its glyphs end at 195.5, on the page: it goes
    // below the picture, at baseline 193, as on main.
    let (baselines, over) = below_a_picture(141.0, 40.0);
    assert_eq!(baselines.first(), Some(&193.0), "{baselines:?}");
    assert!(!over);
    // Lines of exact 20 pt, whose glyphs end 18.5 pt below their top: below a picture of
    // 161 pt they end at 199.5, on the page, and the line goes below it, at baseline 197;
    // below one of 163 pt they would end at 201.5, past the edge, and the lines run over
    // the picture from the body's top instead.
    let (baselines, over) = below_a_picture(161.0, 20.0);
    assert_eq!(baselines.first(), Some(&197.0), "{baselines:?}");
    assert!(!over);
    let (baselines, over) = below_a_picture(163.0, 20.0);
    assert_eq!(baselines.first(), Some(&36.0), "{baselines:?}");
    assert!(over);
}

#[test]
fn a_line_that_fits_keeps_its_place_below_the_object_whatever_its_glyphs() {
    // From the second re-check of #665: lines of exact 20 pt whose text is lowered 30 pt,
    // below a picture of 136 pt from the margin. The first line's box ends on the body,
    // so the line fits, and it goes below the picture as on main, though its lowered
    // glyphs end at 204.5, past the page's edge: only a line that does not fit runs over
    // the object, and nothing is said of the object here. That the text is drawn past the
    // page's edge is reported (#677).
    let document = document(|_, document| {
        let lowered = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_position(Pt(-30.0)),
        );
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (260.0, 136.0),
            at(0.0),
            (VerticalReference::Margin, 0.0),
            wrapping,
        );
        vec![
            Paragraph::new(lowered)
                .with_props(exact())
                .with_inlines([object, words(30, lowered)])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let first = lines(&laid.pages[0]);
    assert!(
        first.first().is_some_and(|&(_, baseline)| baseline > 156.0),
        "{first:?}"
    );
    assert_eq!(text_past_page(&report), ["sections[0].blocks[0]"]);
    let messages = messages(&report);
    assert!(
        !messages
            .iter()
            .any(|m| m.contains("going below it would take the line past the bottom")),
        "{messages:?}"
    );
}

#[test]
fn objects_a_page_runs_over_do_not_end_it_before_a_later_object() {
    // As in `a_line_that_going_below_an_object_would_take_past_the_page_s_edge_runs_over_it`,
    // with a second picture, 40 by 20 and wrapped square, in the paragraph's third line:
    // page 1 runs over both and takes every line that fits, eight.
    let document = document(|style, document| {
        let tall = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, 300.0),
            at(0.0),
            from_paragraph(10.0),
            tall,
        );
        let small = picture(
            document,
            (40.0, 20.0),
            at(200.0),
            from_paragraph(60.0),
            Wrapping::square([0.0; 4]),
        );
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([object, words(20, style), small, words(100, style)])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let first = lines(&laid.pages[0]);
    assert_eq!(first.len(), 8, "{first:?}");
    assert!(
        first.iter().all(|&(_, baseline)| baseline <= 200.0),
        "{first:?}"
    );
}

#[test]
fn a_line_taller_than_the_page_without_an_object_is_reported_as_taller_than_the_body() {
    // A line of exact 300 pt on a page 200 pt high, with no object to go around: it is
    // taller than the body, and nothing is said of an object.
    let document = document(|style, _| {
        vec![
            Paragraph::new(style)
                .with_props(
                    ParagraphProps::default()
                        .with_spacing(Spacing::default().with_line(LineSpacing::Exact(Pt(300.0)))),
                )
                .with_inlines([words(3, style)])
                .into(),
        ]
    });
    let messages = messages(&lay(&document).1);
    assert!(
        messages
            .iter()
            .any(|m| m == "a line is taller than the body of its page"),
        "{messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.starts_with("a line does not go around a floating object")),
        "{messages:?}"
    );
}

/// A picture 60 by 40 at the margin, 25 pt below its paragraph's top, wrapped top and
/// bottom 5 pt above and below it: its band is from 40 to 90.
fn below_the_first_line(document: &mut Document) -> Inline {
    let wrapping = Wrapping {
        wrap: Wrap::TopAndBottom,
        side: WrapSide::BothSides,
        distances: [9.0, 5.0, 9.0, 5.0],
    };
    picture(
        document,
        (60.0, 40.0),
        at(0.0),
        from_paragraph(25.0),
        wrapping,
    )
}

#[test]
fn a_page_takes_the_lines_that_fit_with_the_room_above_them() {
    // The second line goes below the band, from 90; with the room it leaves above it, the
    // page takes five lines, the last from 160 to 180, and the rest go on to page 2.
    let document = document(|style, document| {
        let object = below_the_first_line(document);
        vec![paragraph(style, vec![object], 180)]
    });
    let (laid, _) = lay(&document);
    let baselines: Vec<f64> = lines(&laid.pages[0]).iter().map(|line| line.1).collect();
    assert_eq!(baselines, [36.0, 106.0, 126.0, 146.0, 166.0]);
    assert_eq!(words_per_line(&laid.pages[0]), [9; 5]);
}

#[test]
fn before_word_2013_a_tab_past_the_end_of_a_part_beside_an_object_does_not_take_its_stop() {
    use crate::ir::{TabKind, TabStop};

    // #663: the centred picture (from 120 to 180, its room from 20 to 110 and from 190 to
    // 280), a start stop at 120 from the margin, at 140, then 2 words, a tab and 6 words,
    // in mode 12. Before Word 2013 a tab to a start stop past the end of the line is taken,
    // as past the margin (`E-tab-margin-alone-12`); past the end of a part, at the object,
    // it reaches the part's end instead (a hypothesis until #662's render), and the text
    // after it goes on in the part right of the object: none is drawn over it.
    let beside = document(|style, document| {
        let object = centred(document);
        let props = exact().with_tabs([TabStop::default()
            .with_position(Pt(120.0))
            .with_kind(TabKind::Start)]);
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines([object, words(2, style), Inline::tab(style), words(6, style)])
                .into(),
        ]
    });
    let (laid, _) = lay(&beside);
    let page = &laid.pages[0];
    let over: Vec<(f64, f64)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
            _ => None,
        })
        .filter(|&(x, y)| x > 110.0 && x < 190.0 && y < 70.0)
        .collect();
    assert!(over.is_empty(), "text over the picture at {over:?}");
    assert!(lines(page).first().is_some_and(|&(x, _)| x == 20.0));
    // The tab reaches the end of the left part, and the text after it starts the part right
    // of the picture, at 190; the text goes on in the next line.
    let first: Vec<(f64, f64, String)> = parts(page)
        .into_iter()
        .filter(|(_, y, _)| *y < 60.0)
        .collect();
    assert_eq!(
        first,
        [
            (20.0, 36.0, "AAAA AAAA".to_owned()),
            (190.0, 36.0, "AAAA AAAA AAAA".to_owned()),
            (20.0, 56.0, "AAAA AAAA AAAA".to_owned()),
        ],
    );
    // A part that ends at the paragraph's end indent, not at an object, still takes a start
    // stop past its end, as a line does: a picture at the margin, its room from 90 to 250
    // with an end indent of 30, and a stop at 245 from the margin, at 265, past 250.
    let indented = document(|style, document| {
        let object = picture(
            document,
            (60.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            Wrapping::square([0.0, 0.0, 10.0, 0.0]),
        );
        let props = exact()
            .with_indent(crate::ir::Indent::default().with_end(Pt(30.0)))
            .with_tabs([TabStop::default()
                .with_position(Pt(245.0))
                .with_kind(TabKind::Start)]);
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines([object, words(2, style), Inline::tab(style), words(2, style)])
                .into(),
        ]
    });
    let (laid, _) = lay(&indented);
    let taken = laid.pages[0].items.iter().any(|item| match item {
        DisplayItem::Glyphs(run) => run.origin.x.0 == 265.0 && run.origin.y.0 < 70.0,
        _ => false,
    });
    assert!(
        taken,
        "the text after the tab at the stop past the end indent"
    );
}

/// A paragraph of exact lines with a start stop at `stop` from the margin and an end
/// indent of `end_indent` that holds `objects`, then `text` and 2 words after a tab.
fn tab_after(
    style: RunStyleId,
    objects: Vec<Inline>,
    (stop, end_indent): (f64, f64),
    text: &str,
) -> Block {
    use crate::ir::{Indent, TabKind, TabStop};

    let props = exact()
        .with_indent(Indent::default().with_end(Pt(end_indent)))
        .with_tabs([TabStop::default()
            .with_position(Pt(stop))
            .with_kind(TabKind::Start)]);
    let mut inlines = objects;
    inlines.extend([
        Inline::text(text, style),
        Inline::tab(style),
        words(2, style),
    ]);
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
        .into()
}

#[test]
fn before_word_2013_a_tab_takes_no_stop_past_the_end_of_a_line_over_an_object_it_meets() {
    // #741, in mode 12: a line that ends at its end indent or at the margin, with a floating
    // object just past that end, has no parts. Before Word 2013 a tab to a start stop past
    // the end of the line is taken, as past the margin (`E-tab-margin-alone-12`); a stop
    // over an object the line meets is not, and the tab reaches the line's end, as in a
    // part that ends at an object (a hypothesis until #662's render): the 2 words after it
    // go on the next line, and none is drawn over the object.
    let cases = [
        // An end indent of 80, the line from 20 to 200, and a picture from 220 to 280 on
        // the page, with a stop at 210 from the margin, at 230.
        ((60.0, 50.0), 200.0, (210.0, 80.0)),
        // A picture in the right margin, from 290 to 300, with a stop at 275, at 295.
        ((10.0, 50.0), 270.0, (275.0, 0.0)),
        // A stop on the object's left side is over it: at 200 from the margin, at 220.
        ((60.0, 50.0), 200.0, (200.0, 80.0)),
    ];
    for (size, across, tab) in cases {
        let document = document(|style, document| {
            let wrapping = Wrapping::square([0.0; 4]);
            let object = picture(document, size, at(across), from_paragraph(0.0), wrapping);
            vec![tab_after(style, vec![object], tab, "AAAA AAAA")]
        });
        let (laid, _) = lay(&document);
        let page = &laid.pages[0];
        let (from, to) = (20.0 + across, 20.0 + across + size.0);
        let over: Vec<(f64, f64)> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
                _ => None,
            })
            .filter(|&(x, y)| x >= from && x < to && y < 70.0)
            .collect();
        assert!(over.is_empty(), "text over the picture at {over:?}");
        assert_eq!(
            parts(page),
            [
                (20.0, 36.0, "AAAA AAAA".to_owned()),
                (20.0, 56.0, "AAAA AAAA".to_owned()),
            ],
            "{tab:?}"
        );
    }
    // A line below the object, which it does not meet, still takes the stop: a picture in
    // the right margin, from 290 to 300 and from 20 to 30 down, beside the first line only;
    // the tab on the second line takes the text after it to 295.
    let below = document(|style, document| {
        let wrapping = Wrapping::square([0.0; 4]);
        let object = picture(
            document,
            (10.0, 10.0),
            at(270.0),
            from_paragraph(0.0),
            wrapping,
        );
        let text = ["AAAA"; 11].join(" ");
        vec![tab_after(style, vec![object], (275.0, 0.0), &text)]
    });
    let (laid, _) = lay(&below);
    assert_eq!(
        parts(&laid.pages[0]),
        [
            (20.0, 36.0, ["AAAA"; 9].join(" ")),
            (20.0, 56.0, "AAAA AAAA".to_owned()),
            (295.0, 56.0, "AAAA".to_owned()),
            (20.0, 76.0, "AAAA".to_owned()),
        ]
    );
    // So does a line that goes below an object wrapped top and bottom, from 20 to 60 down,
    // past the picture in the right margin, from 20 to 40: from 60, it meets neither.
    let gone_below = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let above = picture(
            document,
            (100.0, 40.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let wrapping = Wrapping::square([0.0; 4]);
        let margin = picture(
            document,
            (10.0, 20.0),
            at(270.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![tab_after(
            style,
            vec![above, margin],
            (275.0, 0.0),
            "AAAA AAAA",
        )]
    });
    let (laid, report) = lay(&gone_below);
    // Its height settles below the objects: all that is reported is that the word at 295
    // ends past the page's right edge, at 300.
    assert_eq!(
        messages(&report),
        [
            "a line's text or picture is drawn past the right edge of its page, where no page \
             shows it"
        ]
    );
    assert_eq!(
        parts(&laid.pages[0]),
        [
            (20.0, 76.0, "AAAA AAAA".to_owned()),
            (295.0, 76.0, "AAAA".to_owned()),
            (20.0, 96.0, "AAAA".to_owned()),
        ]
    );
    // And a stop past the line's end that is not over an object the line meets, with an
    // end indent of 80, the line from 20 to 200: before a picture from 240 to 280, a stop
    // at 190 from the margin, at 210, whose word ends at 234; past a picture from 220 to
    // 240, a stop at 230, at 250.
    // One on the right side of a picture from 220 to 240, at 240, is past it.
    for (size, across, stop) in [
        ((40.0, 50.0), 220.0, 190.0),
        ((20.0, 50.0), 200.0, 230.0),
        ((20.0, 50.0), 200.0, 220.0),
    ] {
        let document = document(|style, document| {
            let wrapping = Wrapping::square([0.0; 4]);
            let object = picture(document, size, at(across), from_paragraph(0.0), wrapping);
            vec![tab_after(style, vec![object], (stop, 80.0), "AAAA AAAA")]
        });
        let (laid, _) = lay(&document);
        assert_eq!(
            parts(&laid.pages[0]),
            [
                (20.0, 36.0, "AAAA AAAA".to_owned()),
                (20.0 + stop, 36.0, "AAAA".to_owned()),
                (20.0, 56.0, "AAAA".to_owned()),
            ],
            "{stop}"
        );
    }
}

#[test]
fn a_stop_past_a_line_s_end_is_judged_by_the_line_s_own_height() {
    use crate::ir::{TabKind, TabStop};

    // #741, in mode 12: the lines of a paragraph differ in height, in single spacing, with
    // a start stop at 275 from the margin, at 295, and a picture in the right margin, from
    // 290 to 300. The room of a line is first taken for a line as high as the one before;
    // whether the line meets the picture is told by the height it takes.
    let text_after_tab = |picture_down: f64, height: f64, big_first: bool| {
        let document = document(|style, document| {
            let big = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(40.0)),
            );
            let object = picture(
                document,
                (10.0, height),
                at(270.0),
                from_paragraph(picture_down),
                Wrapping::square([0.0; 4]),
            );
            let props = ParagraphProps::default()
                .with_spacing(Spacing::default().with_before(Pt(0.0)).with_after(Pt(0.0)))
                .with_tabs([TabStop::default()
                    .with_position(Pt(275.0))
                    .with_kind(TabKind::Start)]);
            let mut inlines = vec![object];
            if big_first {
                // A first line 46 high with 8 words, then a line 11.5 high with the tab.
                inlines.extend([Inline::text("A ", big), words(10, style)]);
            } else {
                // A first line 11.5 high with 9 words, then a line 46 high with the tab.
                inlines.extend([
                    words(9, style),
                    Inline::text(" ", style),
                    Inline::text("A", big),
                ]);
            }
            inlines.extend([Inline::tab(style), Inline::text("BB BB", style)]);
            vec![
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines(inlines)
                    .into(),
            ]
        });
        let (laid, _) = lay(&document);
        parts(&laid.pages[0])
            .into_iter()
            .find(|(_, _, text)| text.starts_with("BB"))
            .map(|(x, y, _)| (x, y))
    };
    // The second word after the tab goes to a third line, which meets the picture, so the
    // paragraph is laid out around it. The line of the tab, from 66 to 77.5, is above the
    // picture, from 79: the stop is taken, though a line as high as the first would meet the picture.
    assert_eq!(text_after_tab(59.0, 50.0, true), Some((295.0, 75.0)));
    // The line of the tab, from 31.5 to 77.5, meets the picture, from 50: the stop is not
    // taken, though a line as high as the first would not meet it.
    assert_eq!(text_after_tab(30.0, 60.0, false), Some((20.0, 86.5)));
}

#[test]
fn a_line_laid_out_beside_an_object_past_its_end_is_laid_out_again_where_none_is() {
    // A picture in the right margin, from 290 to 300 and from 20 to 180 down, beside the 7
    // lines of 9 words of the first paragraph and the first line of the second, from 160,
    // which takes no stop over it (#741): the second paragraph's tab reaches its end, and
    // its 2 lines do not fit, so widow control moves them on. On page 2, where nothing is
    // past its end, the paragraph is laid out again, and its tab takes the stop at 295.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([0.0; 4]);
        let object = picture(
            document,
            (10.0, 160.0),
            at(270.0),
            from_paragraph(0.0),
            wrapping,
        );
        vec![
            paragraph(style, vec![object], 63),
            tab_after(style, Vec::new(), (275.0, 0.0), "AAAA AAAA"),
        ]
    });
    let (laid, _) = lay(&document);
    assert_eq!(laid.pages.len(), 2);
    assert_eq!(words_per_line(&laid.pages[0]), [9; 7]);
    assert_eq!(
        parts(&laid.pages[1]),
        [
            (20.0, 36.0, "AAAA AAAA".to_owned()),
            (295.0, 36.0, "AAAA".to_owned()),
            (20.0, 56.0, "AAAA".to_owned()),
        ]
    );
}

#[test]
fn shading_and_bar_tabs_reach_through_the_room_above_a_line() {
    use crate::ir::{ColorValue, Shading, TabKind, TabStop};
    use officewright_core::Color;

    // A shaded paragraph with a bar tab, whose second line goes below the band, from 90:
    // its lines are from 20 to 130, and so are the shading and the bar, through the room
    // above the second line too (a hypothesis).
    let document = document(|style, document| {
        let object = below_the_first_line(document);
        let props = exact()
            .with_shading(Some(
                Shading::default().with_fill(ColorValue::Rgb(Color::BLACK)),
            ))
            .with_tabs([TabStop::default()
                .with_position(Pt(200.0))
                .with_kind(TabKind::Bar)]);
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines([object, words(20, style)])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(lines(page).len(), 3);
    let shading: Vec<(f64, f64)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Rect { at, height, .. } => Some((at.y.0, at.y.0 + height.0)),
            _ => None,
        })
        .collect();
    assert_eq!(shading, [(20.0, 130.0)]);
    let bars: Vec<(f64, f64)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Line(line) => Some((line.from.y.0, line.to.y.0)),
            _ => None,
        })
        .collect();
    assert_eq!(bars, [(20.0, 130.0)]);
}

#[test]
fn the_notes_of_a_line_below_an_object_take_the_room_left_under_it() {
    use crate::ir::{Note, NoteKind};

    // A picture 90 high in its place leaves the second line from 140 to 160, and its note
    // no room to start under it: in Word 2013 and later, the line goes on to page 2 with
    // its note.
    let settings =
        crate::ir::DocumentSettings::default().with_compat_mode(crate::ir::CompatMode::Word2013);
    let mut document = Document::new(settings);
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let wrapping = Wrapping {
        wrap: Wrap::TopAndBottom,
        side: WrapSide::BothSides,
        distances: [9.0, 5.0, 9.0, 5.0],
    };
    let object = picture(
        &mut document,
        (60.0, 90.0),
        at(0.0),
        from_paragraph(25.0),
        wrapping,
    );
    let note = document.add_note(Note::new(
        NoteKind::Footnote,
        [Paragraph::new(style)
            .with_props(exact())
            .with_inlines([words(18, style)])
            .into()],
    ));
    let block = Paragraph::new(style)
        .with_props(exact().with_widow_control(false))
        .with_inlines([
            object,
            Inline::text(["AAAA"; 10].join(" "), style),
            Inline::note_reference(note, false, style),
            Inline::text(" AAAA", style),
        ])
        .into();
    document.add_section(Section::new(setup()).with_blocks(vec![block]));
    let (laid, _) = lay(&document);
    let per_page: Vec<(Vec<f64>, Vec<usize>)> = laid
        .pages
        .iter()
        .map(|page| {
            let baselines = lines(page).iter().map(|line| line.1).collect();
            (baselines, words_per_line(page))
        })
        .collect();
    assert_eq!(
        per_page,
        [
            (vec![36.0], vec![9]),
            (vec![36.0, 156.0, 176.0], vec![2, 9, 9])
        ]
    );

    // The second line goes below the band, from 90 to 110, and references a note of four
    // lines, 80 pt and its separator: the 70 pt between the bottom of that line and of the
    // body hold its first two lines only, at 140 and 160, and the other two go on at the
    // foot of page 2, under the rest of the paragraph.
    let document = self::document(|style, document| {
        let object = below_the_first_line(document);
        let note = document.add_note(Note::new(
            NoteKind::Footnote,
            [Paragraph::new(style)
                .with_props(exact())
                .with_inlines([words(36, style)])
                .into()],
        ));
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    object,
                    Inline::text(["AAAA"; 10].join(" "), style),
                    Inline::note_reference(note, false, style),
                    Inline::text(" ".to_owned() + &["AAAA"; 20].join(" "), style),
                ])
                .into(),
        ]
    });
    let (laid, _) = lay(&document);
    let per_page: Vec<(Vec<f64>, Vec<usize>)> = laid
        .pages
        .iter()
        .map(|page| {
            let baselines = lines(page).iter().map(|line| line.1).collect();
            (baselines, words_per_line(page))
        })
        .collect();
    assert_eq!(
        per_page,
        [
            (vec![36.0, 106.0, 156.0, 176.0], vec![9, 9, 9, 9]),
            (vec![36.0, 56.0, 156.0, 176.0], vec![9, 3, 9, 9])
        ]
    );
}

#[test]
fn an_object_that_going_around_it_would_take_to_the_next_page_is_reported() {
    // Seven lines fill page 1 down to 160; the last line there is the first of a paragraph
    // without widow control that anchors a picture after its sixth word. Going around the
    // picture, the line takes 5 words, and the picture goes on to page 2 with the sixth;
    // without it, the line takes 9 words, the picture among them. It stays there, drawn
    // at the paragraph's top over the line, and that is reported.
    let document = document(|style, document| {
        let mut blocks: Vec<Block> = (0..7).map(|_| paragraph(style, Vec::new(), 1)).collect();
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        blocks.push(
            Paragraph::new(style)
                .with_props(exact().with_widow_control(false))
                .with_inlines([
                    words(6, style),
                    object,
                    Inline::text(" ".to_owned() + &["AAAA"; 14].join(" "), style),
                ])
                .into(),
        );
        blocks
    });
    let (laid, report) = lay(&document);
    let page = &laid.pages[0];
    assert_eq!(lines(page).last(), Some(&(20.0, 176.0)));
    assert_eq!(words_per_line(page).last(), Some(&9));
    let pictures: Vec<(f64, f64)> = page
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Image(image) => Some((image.at.x.0, image.at.y.0)),
            _ => None,
        })
        .collect();
    assert_eq!(pictures, [(20.0, 160.0)]);
    let messages = messages(&report);
    let reported = "a line does not go around a floating object it holds where going around it \
                    would take the object to the next page: it runs over or under it";
    assert!(messages.iter().any(|m| m == reported), "{messages:?}");
}

/// Six paragraphs of one word fill page 1 down to 140; then a paragraph of `count` words,
/// kept together and with widow control as `rules` say, that anchors a picture of 100 by 50
/// wrapped square, 10 pt from the text, at its top, after its 12th word. Each page's lines,
/// by where they start, their words, and the pictures it draws.
///
/// Beside the picture, the paragraph's two lines on page 1 leave the picture to the third,
/// on page 2; without it, the second holds it, which page 1 then takes no line from: of the
/// paragraph it may take the first line alone, laid out without the picture.
fn keeping(rules: (bool, bool), count: usize) -> Vec<Drawn> {
    let rest = " ".to_owned() + &vec!["AAAA"; count.saturating_sub(12)].join(" ");
    kept_around(rules, |style, object| {
        vec![words(12, style), object, Inline::text(rest, style)]
    })
}

/// [`keeping`] with the paragraph's inlines that `make` gives around the picture, in the
/// run style it is given.
fn kept_around(
    (keep_lines, widow_control): (bool, bool),
    make: impl FnOnce(RunStyleId, Inline) -> Vec<Inline>,
) -> Vec<Drawn> {
    let document = document(|style, document| {
        let mut blocks: Vec<Block> = (0..6).map(|_| paragraph(style, Vec::new(), 1)).collect();
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let object = picture(
            document,
            (100.0, 50.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let props = exact()
            .with_keep_lines(keep_lines)
            .with_widow_control(widow_control);
        blocks.push(
            Paragraph::new(style)
                .with_props(props)
                .with_inlines(make(style, object))
                .into(),
        );
        blocks
    });
    let (laid, _) = lay(&document);
    laid.pages
        .iter()
        .map(|page| {
            let starts = lines(page).iter().map(|line| line.0).collect();
            let pictures = page
                .items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count();
            (starts, words_per_line(page), pictures)
        })
        .collect()
}

/// A page's lines by where they start, their words, and the pictures it draws.
type Drawn = (Vec<f64>, Vec<usize>, usize);

/// Page 1 of [`keeping`] when it takes none of the paragraph.
fn ones() -> Drawn {
    (vec![20.0; 6], vec![1; 6], 0)
}

/// A page of [`keeping`] with the paragraph's lines from its top, `words` in each, around
/// the picture: three lines beside it, from 130, the rest from the margin.
fn around(words: Vec<usize>) -> Drawn {
    let starts = [130.0, 130.0, 130.0, 20.0, 20.0];
    (starts[..words.len()].to_vec(), words, 1)
}

#[test]
fn a_paragraph_kept_together_goes_on_whole_where_an_object_is_left_out() {
    // Kept together, the paragraph does not split there but goes on whole to page 2,
    // around the picture there: 27 words in lines of 5, 5 and 5 beside it, then 9 and 3.
    let moved = vec![ones(), around(vec![5, 5, 5, 9, 3])];
    assert_eq!(keeping((true, false), 27), moved);
    assert_eq!(keeping((true, true), 27), moved);
}

#[test]
fn widow_control_leaves_no_line_alone_where_an_object_is_left_out() {
    // With widow control, which leaves no line alone at the foot of a page, the paragraph
    // goes on whole to page 2 too.
    assert_eq!(
        keeping((false, true), 27),
        [ones(), around(vec![5, 5, 5, 9, 3])]
    );
}

#[test]
fn a_short_paragraph_kept_together_goes_on_whole_where_an_object_is_left_out() {
    // 18 words, 12 before the picture and 6 after it: whole on page 2, in 5, 5, 5 and 3.
    let moved = vec![ones(), around(vec![5, 5, 5, 3])];
    assert_eq!(keeping((true, true), 18), moved);
    assert_eq!(keeping((false, true), 18), moved);
}

#[test]
fn a_paragraph_that_may_split_takes_no_line_from_an_object_left_out_on() {
    // Neither kept together nor with widow control, the paragraph splits before the line
    // of the picture: page 1 takes its first line, 9 words in the whole column, and draws
    // no picture; page 2 the rest around the picture, which it draws.
    let (mut starts, mut words, _) = ones();
    starts.push(20.0);
    words.push(9);
    assert_eq!(
        keeping((false, false), 27),
        [(starts, words, 0), around(vec![5, 5, 5, 3])]
    );
}

#[test]
fn a_paragraph_kept_together_up_to_a_page_break_goes_on_whole_where_an_object_is_left_out() {
    // Kept together, without widow control: 12 words, the picture, 2 words, a page break
    // and 9 words. Without the picture, its second line holds the picture and ends in the
    // page break; page 1 may take no line from the picture's on, and the break no longer
    // ends what it takes, so the paragraph is kept together up to the break: it goes on
    // whole to page 2, around the picture, in lines of 5, 5 and 4 words, and the 9 words
    // after the break take page 3.
    let drawn = kept_around((true, false), |style, object| {
        vec![
            words(12, style),
            object,
            Inline::text(" AAAA AAAA", style),
            Inline::page_break(style),
            words(9, style),
        ]
    });
    assert_eq!(
        drawn,
        [
            ones(),
            (vec![130.0; 3], vec![5, 5, 4], 1),
            (vec![20.0], vec![9], 0)
        ]
    );
}

#[test]
fn a_paragraph_kept_together_takes_the_line_before_a_page_break_with_an_object_after_it() {
    // Kept together: 3 words, a page break, 2 words, the picture and 5 words. Page 1 takes
    // the line up to the break, 3 words from the margin: the picture's line comes after the
    // break and starts page 2, around the picture, 5 and 2 words, so no cut moves the
    // first line on with it.
    let drawn = kept_around((true, true), |style, object| {
        vec![
            words(3, style),
            Inline::page_break(style),
            words(2, style),
            object,
            Inline::text(" ".to_owned() + &["AAAA"; 5].join(" "), style),
        ]
    });
    let (mut starts, mut words, _) = ones();
    starts.push(20.0);
    words.push(3);
    assert_eq!(drawn, [(starts, words, 0), (vec![130.0; 2], vec![5, 2], 1)]);
}

/// A paragraph of one word, then one of `count` words with widow control that holds, after
/// five of every nine words, four pictures of no size wrapped as `wrap`, placed from the
/// margin and the paragraph.
fn many_objects(count: usize, wrap: Wrap) -> Document {
    document(|style, document| {
        let wrapping = Wrapping {
            wrap,
            ..Wrapping::square([0.0; 4])
        };
        let mut inlines = Vec::new();
        for word in 0..count {
            inlines.push(Inline::text("AAAA ", style));
            if word % 9 == 4 {
                for _ in 0..4 {
                    inlines.push(picture(
                        document,
                        (0.0, 0.0),
                        at(0.0),
                        from_paragraph(0.0),
                        wrapping,
                    ));
                }
            }
        }
        vec![
            paragraph(style, Vec::new(), 1),
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines(inlines)
                .into(),
        ]
    })
}

#[test]
fn wrapping_walks_the_lines_of_each_page_only() {
    // On every page the paragraph goes on to, the wrapping walks its lines that can be on
    // that page, not all those left: twice the words, on twice the pages, walk about twice
    // the lines, whether the pictures wrap text or not.
    for wrap in [Wrap::None, Wrap::Square] {
        let walked = |count: usize| {
            super::WRAP_WALKED.with(|walked| walked.set(0));
            let (laid, _) = lay(&many_objects(count, wrap));
            let pages = laid.pages.len();
            (pages, super::WRAP_WALKED.with(std::cell::Cell::get))
        };
        let (short, long) = (walked(900), walked(1800));
        assert_eq!((short.0, long.0), (13, 26), "{wrap:?}");
        assert!(long.1 <= short.1 * 5 / 2, "{wrap:?}: {short:?} {long:?}");
    }
}

/// The pages of `document`: each page's lines by where they start, their words, and the
/// pictures it draws.
fn drawn(document: &Document) -> Vec<Drawn> {
    let (laid, _) = lay(document);
    laid.pages
        .iter()
        .map(|page| {
            let starts = lines(page).iter().map(|line| line.0).collect();
            let pictures = page
                .items
                .iter()
                .filter(|item| matches!(item, DisplayItem::Image(_)))
                .count();
            (starts, words_per_line(page), pictures)
        })
        .collect()
}

/// A picture of 100 by 50 at the margin, at its paragraph's top, wrapped square 10 pt from
/// the text.
fn small(document: &mut Document) -> Inline {
    let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
    picture(
        document,
        (100.0, 50.0),
        at(0.0),
        from_paragraph(0.0),
        wrapping,
    )
}

#[test]
fn a_line_that_went_below_an_object_on_the_page_before_is_laid_out_again() {
    // A picture 200 high wrapped top and bottom, 65 pt below the paragraph's top: its band
    // is from 85 to 285. Lines 0 to 2 stay above it; line 3 goes below it, past the body,
    // and widow control moves line 2 on with it. On page 2, line 3 keeps the gap it took on
    // page 1 until it is laid out again there, where nothing is in its way: page 2 takes
    // both, 9 and 3 words.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let object = picture(
            document,
            (100.0, 200.0),
            at(0.0),
            from_paragraph(65.0),
            wrapping,
        );
        vec![paragraph(style, vec![object], 30)]
    });
    assert_eq!(
        drawn(&document),
        [
            (vec![20.0; 2], vec![9, 9], 1),
            (vec![20.0; 2], vec![9, 3], 0)
        ]
    );
}

#[test]
fn a_page_measures_the_lines_it_lays_out_again_not_those_of_the_page_before() {
    // A picture 200 high wrapped top and bottom, 25 pt below the paragraph's top, its band
    // from 45 to 245: the paragraph's second line goes below it, past the body, and starts
    // page 2 with that gap; and one 100 wide wrapped square 10 pt from the text, after the
    // 48th word, on page 2. Laid out again for page 2, its lines take the whole body, and
    // the first three go around the second picture: 5, 5 and 5 words, then 9.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let tall = picture(
            document,
            (100.0, 200.0),
            at(0.0),
            from_paragraph(25.0),
            wrapping,
        );
        let small = small(document);
        vec![
            Paragraph::new(style)
                .with_props(exact().with_widow_control(false))
                .with_inlines([
                    tall,
                    words(48, style),
                    small,
                    Inline::text(" ".to_owned() + &["AAAA"; 60].join(" "), style),
                ])
                .into(),
        ]
    });
    let pages = drawn(&document);
    assert_eq!(
        pages.get(1),
        Some(&(
            vec![130.0, 130.0, 130.0, 20.0, 20.0, 20.0, 20.0, 20.0],
            vec![5, 5, 5, 9, 9, 9, 9, 9],
            1
        ))
    );
    assert_eq!(pages.get(2), Some(&(vec![20.0; 5], vec![9, 9, 9, 9, 3], 0)));

    // A picture 400 high wrapped square at the paragraph's top: its lines take 5 words down
    // to 420, so page 2 starts with lines 5 words wide. Laid out again for page 2, beside
    // nothing, they take 9 words, and the second picture's lines go around it.
    let document = self::document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let tall = picture(
            document,
            (100.0, 400.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let small = small(document);
        vec![
            Paragraph::new(style)
                .with_props(exact().with_widow_control(false))
                .with_inlines([
                    tall,
                    words(86, style),
                    small,
                    Inline::text(" ".to_owned() + &["AAAA"; 60].join(" "), style),
                ])
                .into(),
        ]
    });
    let pages = drawn(&document);
    assert_eq!(
        pages.get(1),
        Some(&(
            vec![130.0, 130.0, 130.0, 20.0, 20.0, 20.0, 20.0, 20.0],
            vec![5, 5, 5, 9, 9, 9, 9, 9],
            1
        ))
    );
}

#[test]
fn a_picture_mid_way_in_the_last_line_is_left_out_where_its_page_does_not_draw_it() {
    // 73 words, each an inline of its own, and the picture after the 71st. In the column
    // the 73rd starts the ninth line, at 180; laid out around the picture, the text after it
    // is mid-way in the tenth line. The picture goes on to page 2 with its line: page 1
    // takes 7 lines of 9 words around nothing, and page 2 draws the picture, beside it the
    // 10 words left.
    let document = document(|style, document| {
        let small = small(document);
        let mut inlines: Vec<Inline> = Vec::new();
        for word in 0..73 {
            inlines.push(Inline::text("AAAA ", style));
            if word == 70 {
                inlines.push(small.clone());
            }
        }
        vec![
            Paragraph::new(style)
                .with_props(exact().with_widow_control(false))
                .with_inlines(inlines)
                .into(),
        ]
    });
    assert_eq!(
        drawn(&document),
        [
            (vec![20.0; 7], vec![9; 7], 0),
            (vec![130.0; 2], vec![5, 5], 1)
        ]
    );
}

#[test]
fn wrapping_walks_no_line_past_a_page_break() {
    // A paragraph of `count` words, each followed by a page break, in exact lines of
    // 0.05 pt, 3,200 of which the body holds: each page takes one line, and the wrapping
    // walks no line past its break, so that twice the words walk about twice the lines.
    let walked = |count: usize| {
        let document = document(|style, _| {
            let props = ParagraphProps::default().with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(0.05)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            );
            let inlines =
                (0..count).flat_map(|_| [Inline::text("AAAA", style), Inline::page_break(style)]);
            vec![
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines(inlines)
                    .into(),
            ]
        });
        super::WRAP_WALKED.with(|walked| walked.set(0));
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let laid = paginate(&document, &mut fonts, &mut shaper, 10_000).expect("pages");
        (
            laid.pages.len(),
            super::WRAP_WALKED.with(std::cell::Cell::get),
        )
    };
    let (short, long) = (walked(300), walked(600));
    assert_eq!((short.0, long.0), (300, 600));
    assert!(long.1 <= short.1 * 5 / 2, "{short:?} {long:?}");
}

#[test]
fn a_page_goes_around_an_object_its_first_line_takes_in_once_laid_out_again() {
    // A picture 400 high at the margin, wrapped square, beside which the lines take 5
    // words, and one 200 high 150 pt from the margin, wrapped top and bottom from 25 pt
    // below the paragraph's top, its band from 45 to 245: the second line goes below it,
    // beside the first, and starts page 2 with its gap and its room, 5 words, before
    // `small`, which the twelfth word brings. Laid out again for page 2, beside nothing,
    // that line takes in `small`, which page 2 draws: its lines go around it, 5, 5 and 5
    // words, then 9, and nothing is reported.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let a = picture(
            document,
            (100.0, 400.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let top_and_bottom = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let b = picture(
            document,
            (100.0, 200.0),
            at(150.0),
            from_paragraph(25.0),
            top_and_bottom,
        );
        let small = small(document);
        vec![
            Paragraph::new(style)
                .with_props(exact().with_widow_control(false))
                .with_inlines([
                    a,
                    b,
                    words(12, style),
                    small,
                    Inline::text(" ".to_owned() + &["AAAA"; 60].join(" "), style),
                ])
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
    let pages = drawn(&document);
    assert_eq!(
        pages.get(1),
        Some(&(
            vec![130.0, 130.0, 130.0, 20.0, 20.0, 20.0, 20.0, 20.0],
            vec![5, 5, 5, 9, 9, 9, 9, 9],
            1
        ))
    );
    assert_eq!(laid.pages.len(), pages.len());

    // Lines of 80 pt, two to a page, beside a picture 150 wide, where they take 3 words:
    // page 2 starts with lines 3 words wide, and laid out again for it, its first line
    // takes in `small`. It goes around it, 5 words from 130, then 9.
    let document = self::document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let a = picture(
            document,
            (150.0, 400.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let small = small(document);
        let props = ParagraphProps::default()
            .with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(80.0)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            )
            .with_widow_control(false);
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines([
                    a,
                    words(13, style),
                    small,
                    Inline::text(" ".to_owned() + &["AAAA"; 20].join(" "), style),
                ])
                .into(),
        ]
    });
    let (_, report) = lay(&document);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
    let pages = drawn(&document);
    assert_eq!(
        pages.get(..2),
        Some(
            &[
                (vec![180.0; 2], vec![3, 3], 1),
                (vec![130.0, 20.0], vec![5, 9], 1)
            ][..]
        )
    );
}

#[test]
fn the_text_after_a_page_break_is_what_its_page_leaves_out() {
    // `small`, 5 words beside it, a page break and 5 words: page 1 goes around `small`, and
    // page 2 takes the 5 words after the break. The first limit is the item after the
    // break, and nothing is reported.
    let document = document(|style, document| {
        let small = small(document);
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    small,
                    words(5, style),
                    Inline::page_break(style),
                    words(5, style),
                ])
                .into(),
        ]
    });
    let (_, report) = lay(&document);
    assert!(messages(&report).is_empty(), "{:?}", messages(&report));
    assert_eq!(
        drawn(&document),
        [(vec![130.0], vec![5], 1), (vec![20.0], vec![5], 0)]
    );
}

#[test]
fn a_page_whose_first_line_does_not_fit_goes_around_an_object_it_takes_in() {
    // Lines of 170 pt, taller than the body, beside a picture 150 wide, where they take 3
    // words: no line fits a page, which takes one all the same. Laid out again for page 2,
    // beside nothing, its line takes in `small`, which it draws: the line goes around it, 5
    // words from 130, and nothing is reported.
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let a = picture(
            document,
            (150.0, 400.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let small = small(document);
        let props = ParagraphProps::default()
            .with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(170.0)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            )
            .with_widow_control(false);
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines([
                    a,
                    words(8, style),
                    small,
                    Inline::text(" ".to_owned() + &["AAAA"; 20].join(" "), style),
                ])
                .into(),
        ]
    });
    let (_, report) = lay(&document);
    let messages = messages(&report);
    assert!(
        !messages.iter().any(|m| m.contains("does not go around")),
        "{messages:?}"
    );
    let pages = drawn(&document);
    assert_eq!(pages.get(1), Some(&(vec![130.0], vec![5], 1)));
}

#[test]
fn a_page_whose_rounds_start_over_counts_only_the_objects_of_the_lines_it_takes() {
    use crate::wrap::MAX_EXCLUSIONS;

    // The paragraph of the test above, with more pictures like `small` after it than a page
    // wraps around, each followed by 5 words. Page 2's rounds start over, as there, with
    // no object left out: the objects of the paragraph's later lines are more than a page
    // wraps around, but the page takes one line, which draws one picture, as without them,
    // and nothing is reported (#654).
    let document = document(|style, document| {
        let wrapping = Wrapping::square([10.0, 0.0, 10.0, 0.0]);
        let a = picture(
            document,
            (150.0, 400.0),
            at(0.0),
            from_paragraph(0.0),
            wrapping,
        );
        let props = ParagraphProps::default()
            .with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(170.0)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            )
            .with_widow_control(false);
        let mut inlines = vec![
            a,
            words(8, style),
            small(document),
            Inline::text(" ".to_owned() + &["AAAA"; 20].join(" "), style),
        ];
        for _ in 0..MAX_EXCLUSIONS + 8 {
            inlines.push(small(document));
            inlines.push(Inline::text(" ".to_owned() + &["AAAA"; 5].join(" "), style));
        }
        vec![
            Paragraph::new(style)
                .with_props(props)
                .with_inlines(inlines)
                .into(),
        ]
    });
    let (laid, report) = lay(&document);
    let messages = messages(&report);
    assert!(
        !messages
            .iter()
            .any(|m| m.contains("floating objects of a page only")),
        "{messages:?}"
    );
    assert!(
        laid.pages
            .iter()
            .all(|page| page.exclusions.len() < MAX_EXCLUSIONS)
    );
    let pages = drawn(&document);
    assert_eq!(pages.get(1), Some(&(vec![130.0], vec![5], 1)));
}

#[test]
fn a_page_goes_around_an_object_at_the_first_item_it_left_out() {
    // A picture 200 high wrapped top and bottom 65 pt below the paragraph's top, 36 words
    // and a line break, then `small` and 5 words: page 2's first limit is `small`'s item,
    // which the page's lines take in laid out again; they go around it, 5, 4 and 5 words.
    let document = document(|style, document| {
        let wrapping = Wrapping {
            wrap: Wrap::TopAndBottom,
            side: WrapSide::BothSides,
            distances: [0.0; 4],
        };
        let t = picture(
            document,
            (100.0, 200.0),
            at(0.0),
            from_paragraph(65.0),
            wrapping,
        );
        let small = small(document);
        vec![
            Paragraph::new(style)
                .with_props(exact())
                .with_inlines([
                    t,
                    words(36, style),
                    Inline::line_break(crate::ir::BreakClear::None, style),
                    small,
                    words(5, style),
                ])
                .into(),
        ]
    });
    let pages = drawn(&document);
    assert_eq!(
        pages.get(1).map(|page| (&page.1, page.2)),
        Some((&vec![5, 4, 5], 1))
    );
}

/// The message of a line whose glyphs reach past the bottom edge of its page (#677).
const TEXT_PAST_PAGE: &str =
    "a line's text or picture is drawn past the bottom edge of its page, where no page shows it";

/// Where the entries of `report` say that a line's text is drawn past the bottom edge of
/// its page, each of the kind `overflow`.
fn text_past_page(report: &LayoutReport) -> Vec<String> {
    report
        .entries()
        .iter()
        .filter(|entry| entry.message() == TEXT_PAST_PAGE)
        .inspect(|entry| assert_eq!(entry.kind(), crate::ReportKind::Overflow))
        .map(|entry| entry.location().to_string())
        .collect()
}

/// The input of #677: one paragraph of 120 words raised `position` pt, in lines of exact
/// 20 pt, laid out. Page 1 holds eight lines of nine words, the last from 160 to 180, its
/// baseline at 176 and its glyphs, 2.5 pt deep, ending at 178.5 less `position`.
fn positioned_paragraph(position: f64) -> (Paginated, LayoutReport) {
    let document = document(|_, document| {
        let style = positioned(document, position);
        vec![paragraph(style, Vec::new(), 120)]
    });
    lay(&document)
}

#[test]
fn a_line_whose_lowered_text_ends_past_the_page_s_edge_is_reported() {
    // #677: text lowered 30 pt in lines of exact 20 pt. The eighth line's box ends at the
    // bottom of the body, 180, so it fits on page 1, but its glyphs are drawn on a baseline
    // at 206 and end at 208.5, past the page's edge at 200: the layout keeps the line there
    // and reports it, once, at its paragraph.
    let (laid, report) = positioned_paragraph(-30.0);
    let first = lines(&laid.pages[0]);
    assert_eq!(first.len(), 8, "{first:?}");
    assert_eq!(first.last(), Some(&(20.0, 206.0)));
    assert_eq!(text_past_page(&report), ["sections[0].blocks[0]"]);
    // Lowered 22 pt, its glyphs end at 200.5, just past the edge.
    let (laid, report) = positioned_paragraph(-22.0);
    assert_eq!(lines(&laid.pages[0]).last(), Some(&(20.0, 198.0)));
    assert_eq!(text_past_page(&report), ["sections[0].blocks[0]"]);
}

#[test]
fn a_line_whose_text_ends_on_the_page_is_not_reported() {
    // Lowered 21.5 pt, the eighth line's glyphs end at 200, on the page's edge; lowered
    // 10 pt, at 188.5; not lowered, at 178.5: nothing is said, and page 1 holds the same
    // lines as with text lowered further.
    for position in [-21.5, -10.0, 0.0] {
        let (laid, report) = positioned_paragraph(position);
        let first = lines(&laid.pages[0]);
        assert_eq!(first.len(), 8, "{position}: {first:?}");
        assert_eq!(first.last(), Some(&(20.0, 176.0 - position)), "{position}");
        assert!(text_past_page(&report).is_empty(), "{position}");
    }
    // Raised 30 pt, the glyphs of every line end above its box: nothing is said.
    let (laid, report) = positioned_paragraph(30.0);
    assert_eq!(lines(&laid.pages[0]).last(), Some(&(20.0, 146.0)));
    assert!(text_past_page(&report).is_empty());
}

#[test]
fn a_line_at_the_page_s_edge_is_measured_by_the_glyphs_it_draws() {
    // A body that reaches the page's bottom edge, in lines of exact 10 pt: a line's box
    // ends 2 pt below its baseline, the glyphs of the test font at 10 pt 2.5 pt below it.
    // The eighteenth line, from 190 to 200, is the last on page 1: its text ends at 200.5,
    // past the edge, and is reported. Superscripts there, drawn smaller and higher, end
    // above the edge, though the line's descent is that of their full size; an empty
    // paragraph there, whose mark is as deep, draws nothing: nothing is said of either.
    // Nor of a paragraph there that only anchors a picture, which is drawn elsewhere, or
    // that only holds the mark of a note's reference: neither draws on its line.
    // Nor of the lower-case letters of small capitals, drawn at 8 pt, whose glyphs are 2 pt
    // deep and end at 200, on the edge; the capitals beside them end past it (#767).
    let run = || {
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
    };
    let holding = |make: &dyn Fn(&mut Document, RunStyleId) -> Vec<Inline>, run: RunStyle| {
        let mut document = Document::default();
        let style = document.add_run_style(run);
        let last = make(&mut document, style);
        let props = ParagraphProps::default().with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(10.0)))
                .with_before(Pt(0.0))
                .with_after(Pt(0.0)),
        );
        let blocks: Vec<Block> = (0..18)
            .map(|n| {
                let inlines = if n == 17 {
                    last.clone()
                } else {
                    vec![words(1, style)]
                };
                Paragraph::new(style)
                    .with_props(props.clone())
                    .with_inlines(inlines)
                    .into()
            })
            .collect();
        let setup = setup().with_margins(setup().margins().with_bottom(Pt(0.0)));
        document.add_section(Section::new(setup).with_blocks(blocks));
        let (laid, report) = lay(&document);
        (laid.pages.len(), text_past_page(&report))
    };
    let to_the_edge = |text: &str, run| holding(&|_, style| vec![Inline::text(text, style)], run);
    let past = (1, vec!["sections[0].blocks[17]".to_owned()]);
    assert_eq!(to_the_edge("AAAA", run()), past);
    let superscript = run().with_vertical(VerticalPosition::Superscript);
    assert_eq!(to_the_edge("AAAA", superscript), (1, Vec::new()));
    assert_eq!(holding(&|_, _| Vec::new(), run()), (1, Vec::new()));
    let anchor = |document: &mut Document, _| {
        let wrapping = Wrapping {
            wrap: Wrap::None,
            ..Wrapping::square([0.0; 4])
        };
        let down = (VerticalReference::Margin, 0.0);
        vec![picture(document, (50.0, 50.0), at(0.0), down, wrapping)]
    };
    assert_eq!(holding(&anchor, run()), (1, Vec::new()));
    let mark = |document: &mut Document, style| {
        let note = crate::ir::Note::new(crate::ir::NoteKind::Endnote, []);
        let note = document.add_note(note);
        vec![Inline::note_reference(note, true, style)]
    };
    assert_eq!(holding(&mark, run()), (1, Vec::new()));
    let small = || run().with_small_caps(true);
    assert_eq!(to_the_edge("aaaa", small()), (1, Vec::new()));
    assert_eq!(to_the_edge("Aaaa", small()), past);
}

#[test]
fn lowered_text_of_a_footer_and_of_a_footnote_past_the_page_s_edge_is_reported() {
    // A footer of one line of exact 20 pt ending 10 pt above the page's bottom edge, from
    // 170 to 190, its text lowered 30 pt: its glyphs end at 218.5. A footnote of such a
    // line at the bottom of the body, from 160 to 180: at 208.5. Each is reported at its
    // paragraph; not lowered, their glyphs end at 188.5 and 178.5, and nothing is said.
    let laid = |in_footer: bool, position: f64| {
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let lowered = positioned(&mut document, position);
        let line = paragraph(lowered, Vec::new(), 1);
        let setup = setup().with_margins(setup().margins().with_footer(Pt(10.0)));
        let mut section = Section::new(setup);
        let mut text = vec![words(1, style)];
        if in_footer {
            section = section.with_footers(HeaderFooterSet::default().with_primary([line]));
        } else {
            let note = crate::ir::Note::new(crate::ir::NoteKind::Footnote, [line]);
            let note = document.add_note(note);
            text.push(Inline::note_reference(note, false, style));
        }
        let body = Paragraph::new(style).with_props(exact()).with_inlines(text);
        document.add_section(section.with_blocks(vec![body.into()]));
        let (laid, report) = lay(&document);
        // The lowest baseline of the page, the footer's or the note's.
        let lowest = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.y.0),
                _ => None,
            })
            .fold(f64::NEG_INFINITY, f64::max);
        (laid.pages.len(), lowest, text_past_page(&report))
    };
    let footer = vec!["sections[0].footers.primary[0]".to_owned()];
    assert_eq!(laid(true, -30.0), (1, 216.0, footer));
    assert_eq!(laid(true, 0.0), (1, 186.0, Vec::new()));
    let note = vec!["notes[0].blocks[0]".to_owned()];
    assert_eq!(laid(false, -30.0), (1, 206.0, note));
    assert_eq!(laid(false, 0.0), (1, 176.0, Vec::new()));
}

#[test]
fn a_picture_on_a_line_past_the_page_s_edge_is_reported() {
    // A first line stays on its page however tall: a picture 250 pt high in a line of its
    // own stands on a baseline at 270, past the page's edge at 200.
    let document = document(|style, document| {
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::Object(crate::ir::InlineObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(250.0)),
        ));
        vec![Paragraph::new(style).with_inlines([picture]).into()]
    });
    let (_, report) = lay(&document);
    assert_eq!(text_past_page(&report), ["sections[0].blocks[0]"]);
}

#[test]
fn many_short_lines_beside_many_outlines_take_time_in_proportion_to_the_page() {
    use crate::ir::WrapPoint;

    // From the re-check of #678: 32 pictures stacked 16 pt from the margin, 100 pt wide,
    // each wrapped through around a comb of 1023 points (a bar along its top and 255
    // teeth), beside 3200 lines of exact spacing of 0.05 pt, each in the part right of the
    // combs. Each line went around every point of every comb, which took a minute; the
    // page goes around at most `MAX_PAGE_OUTLINE_POINTS` points in all, the first comb's,
    // and the other combs go around their frames, which is reported.
    let comb: Vec<WrapPoint> = {
        let teeth = 255;
        let step = 1.0 / (2 * teeth) as f64;
        let mut corners = vec![(0.0, 0.0)];
        for tooth in 0..teeth {
            let (x0, x1) = ((2 * tooth) as f64 * step, (2 * tooth + 1) as f64 * step);
            corners.extend([(x0, 1.0), (x1, 1.0), (x1, 0.05)]);
            if tooth + 1 < teeth {
                corners.push(((2 * tooth + 2) as f64 * step, 0.05));
            }
        }
        corners.extend([(1.0, 0.05), (1.0, 0.0)]);
        corners.truncate(1023);
        corners
            .into_iter()
            .map(|(x, y)| WrapPoint::default().with_x(x).with_y(y))
            .collect()
    };
    // The lines in paragraphs of their own after the combs' paragraph (`own` false), or in
    // that paragraph, after line breaks (`own` true), which lays its lines out around its
    // own objects.
    let laid_out = |own: bool| {
        let document = document(|style, document| {
            let combs: Vec<Inline> = (0..32)
                .map(|_| {
                    let image =
                        document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
                    Inline::anchored(
                        AnchoredObject::new(
                            ObjectContent::Picture(Picture::new(image)),
                            Size::new(Pt(100.0), Pt(160.0)),
                            HorizontalAnchor::default()
                                .with_relative_to(HorizontalReference::Margin)
                                .with_placement(at(16.0)),
                            VerticalAnchor::default()
                                .with_relative_to(VerticalReference::Margin)
                                .with_placement(VerticalPlacement::Offset(Pt(0.0))),
                        )
                        .with_wrap(Wrap::Through)
                        .with_wrap_polygon(comb.iter().copied()),
                    )
                })
                .collect();
            let short = ParagraphProps::default().with_spacing(
                Spacing::default()
                    .with_line(LineSpacing::Exact(Pt(0.05)))
                    .with_before(Pt(0.0))
                    .with_after(Pt(0.0)),
            );
            if own {
                let mut inlines = combs;
                for _ in 0..3200 {
                    inlines.push(Inline::text("A", style));
                    inlines.push(Inline::line_break(crate::ir::BreakClear::None, style));
                }
                return vec![
                    Paragraph::new(style)
                        .with_props(short)
                        .with_inlines(inlines)
                        .into(),
                ];
            }
            let mut blocks = vec![
                Paragraph::new(style)
                    .with_props(short.clone())
                    .with_inlines(combs)
                    .into(),
            ];
            blocks.extend((0..3200).map(|_| {
                Block::from(
                    Paragraph::new(style)
                        .with_props(short.clone())
                        .with_inlines([Inline::text("A", style)]),
                )
            }));
            blocks
        });
        let started = std::time::Instant::now();
        let (laid, report) = lay(&document);
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs_f64() < 20.0, "{elapsed:?}");
        // The lines go beside the combs, right of them, on the first page.
        let beside = lines(&laid.pages[0])
            .iter()
            .filter(|&&(x, _)| x >= 136.0)
            .count();
        assert!(beside > 3000, "{beside} lines beside the combs");
        let messages = messages(&report);
        assert!(
            messages
                .iter()
                .any(|m| m.contains("goes around its frame, not its outline")),
            "{messages:?}"
        );
    };
    laid_out(false);
    laid_out(true);
}

#[test]
fn the_outline_points_of_a_page_are_spent_across_its_paragraphs() {
    use crate::ir::WrapPoint;

    // A first paragraph anchors an outline of 1020 points at the page's top, 10 pt high,
    // above the paragraphs after it, which leaves the page 4 of `MAX_PAGE_OUTLINE_POINTS`;
    // a second anchors a U wrapped through, its outline of 9 points, from 80 to 188 pt
    // across, its opening from 93.5 to 174.5.
    // The U goes around its frame, so the lines of a third paragraph beside it take no
    // part in its opening, and nor do those of the U's own paragraph, laid out around its
    // own objects with the points the page has left, when it holds the lines itself.
    let through = |document: &mut Document, points: Vec<(f64, f64)>, at_x, at_y, size| {
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        Inline::anchored(
            AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(size), Pt(size)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(at(at_x)),
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Margin)
                    .with_placement(VerticalPlacement::Offset(Pt(at_y))),
            )
            .with_wrap(Wrap::Through)
            .with_wrap_polygon(
                points
                    .into_iter()
                    .map(|(x, y)| WrapPoint::default().with_x(x).with_y(y)),
            ),
        )
    };
    for own in [false, true] {
        let document = document(|style, document| {
            let many = (0..1020)
                .map(|n| (f64::from(n) / 1019.0, f64::from(n % 2)))
                .collect();
            let u = vec![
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
            let far = through(document, many, 0.0, 0.0, 10.0);
            let u = through(document, u, 60.0, 0.0, 108.0);
            if own {
                vec![
                    paragraph(style, vec![far], 1),
                    paragraph(style, vec![u], 40),
                ]
            } else {
                vec![
                    paragraph(style, vec![far], 1),
                    paragraph(style, vec![u], 1),
                    paragraph(style, Vec::new(), 40),
                ]
            }
        });
        let (laid, _) = lay(&document);
        let in_opening: Vec<(f64, f64)> = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
                _ => None,
            })
            .filter(|&(x, y)| x > 90.0 && x < 175.0 && y < 128.0)
            .collect();
        assert!(
            in_opening.is_empty(),
            "own {own}: text in the U's opening at {in_opening:?}"
        );
    }
}

/// The first picture that `page` draws: where its frame is, and its size, before it is turned.
fn drawn_picture(page: &Page) -> ((f64, f64), (f64, f64)) {
    page.items
        .iter()
        .find_map(|item| match item {
            DisplayItem::Image(image) => Some((
                (image.at.x.0, image.at.y.0),
                (image.width.0, image.height.0),
            )),
            _ => None,
        })
        .expect("a picture")
}

/// Effects at the left, top, right and bottom.
fn effects([left, top, right, bottom]: [f64; 4]) -> Insets {
    Insets::default()
        .with_left(Pt(left))
        .with_top(Pt(top))
        .with_right(Pt(right))
        .with_bottom(Pt(bottom))
}

/// What is reported of a turned picture that may cover the text around it.
const MAY_COVER: &str = "text leaves pictures turned by about 90 or 270 degrees the room of their \
                         upright frame in the compatibility modes of Word 2007 and older: they may \
                         cover text";

/// The messages for a picture turned by a quarter in the compatibility mode `mode`, which has the
/// room of its upright frame in the older ones.
fn of_upright_room(mode: CompatMode) -> Vec<&'static str> {
    match mode {
        CompatMode::Word2003 | CompatMode::Word2007 => vec![MAY_COVER],
        _ => vec![],
    }
}

#[test]
fn text_goes_around_the_turned_frame_of_a_picture_turned_by_a_quarter() {
    // `E-picture-turned` cases 01, 11, 15 and 16. A picture of 60 by 30, 40 right of the
    // margin and 35 below its paragraph: its frame from 60 to 120 across and 55 to 85 down,
    // turned by a quarter from 75 to 105 and from 40 to 100.
    let laid = |mode: CompatMode, rotation: f64, wrap: Wrap, around: [f64; 4]| {
        let document = document_in(mode, |style, document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image).with_rotation(rotation)),
                Size::new(Pt(60.0), Pt(30.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(at(40.0)),
                VerticalAnchor::default().with_placement(VerticalPlacement::Offset(Pt(35.0))),
            )
            .with_wrap(wrap)
            .with_effect_extent(effects(around))
            .with_distances(Insets::default().with_left(Pt(4.0)).with_right(Pt(7.0)));
            let count = if wrap == Wrap::Square { 40 } else { 27 };
            vec![paragraph(style, vec![Inline::anchored(object)], count)]
        });
        let (laid, report) = lay(&document);
        let expected = of_upright_room(mode);
        assert_eq!(messages(&report), expected, "{mode:?} {rotation} {wrap:?}");
        // The picture is drawn where the document puts it whatever its room.
        assert_eq!(drawn_picture(&laid.pages[0]), ((60.0, 55.0), (60.0, 30.0)));
        laid
    };
    let none = [0.0; 4];
    let (new, older, old) = (
        CompatMode::Word2013,
        CompatMode::Word2010,
        CompatMode::Word2007,
    );
    for (mode, rotation, around, expected) in [
        // Below the turned frame, at 100, and 20 further down with effects of 10 above and 20
        // below, which take the first line's place too.
        (new, 90.0, none, [36.0, 116.0, 136.0]),
        (older, 270.0, none, [36.0, 116.0, 136.0]),
        (new, 90.0, [0.0, 10.0, 0.0, 20.0], [136.0, 156.0, 176.0]),
        // Below the upright frame, at 85, and with effects of 20 below it.
        (new, 30.0, none, [36.0, 101.0, 121.0]),
        (old, 90.0, none, [36.0, 101.0, 121.0]),
        (old, 90.0, [0.0, 10.0, 0.0, 20.0], [36.0, 121.0, 141.0]),
    ] {
        let laid = laid(mode, rotation, Wrap::TopAndBottom, around);
        let baselines: Vec<f64> = lines(&laid.pages[0]).iter().map(|line| line.1).collect();
        assert_eq!(baselines, expected, "{mode:?} {rotation} {around:?}");
    }
    for (mode, rotation, around, words, right) in [
        // The lines from 40 to 100 beside the turned frame, 7 pt past its side at 105, and 51 pt
        // wide before it; past effects of 4 pt at the right, and 48 wide with 3 at the left.
        (new, 90.0, none, 2, 112.0),
        (new, 90.0, [3.0, 0.0, 4.0, 0.0], 1, 116.0),
        // 7 pt past the upright frame, at 120, and 36 wide before it.
        (new, 30.0, none, 1, 127.0),
        (old, 90.0, none, 1, 127.0),
    ] {
        let laid = laid(mode, rotation, Wrap::Square, around);
        let beside: Vec<(f64, f64, usize)> = parts(&laid.pages[0])
            .iter()
            .filter(|part| part.1 > 40.0 && part.1 < 100.0)
            .map(|(x, baseline, text)| (*x, *baseline, text.split_whitespace().count()))
            .collect();
        let fit = if right == 127.0 { 5 } else { 6 };
        let expected: Vec<(f64, f64, usize)> = [56.0, 76.0, 96.0]
            .into_iter()
            .flat_map(|baseline| [(20.0, baseline, words), (right, baseline, fit)])
            .collect();
        assert_eq!(beside, expected, "{mode:?} {rotation} {around:?}");
    }
}

#[test]
fn a_picture_turned_by_a_quarter_takes_its_turned_frame_s_room_in_its_line() {
    // `E-picture-turned` cases 08, 09 and 10. A picture of 60 by 30 after a word of 24 pt and a
    // space of 2.5: turned by a quarter it is 30 wide and 60 high, on the baseline, with its
    // effects around it.
    let around = [3.0, 10.0, 4.0, 20.0];
    let (new, older, old) = (
        CompatMode::Word2013,
        CompatMode::Word2010,
        CompatMode::Word2007,
    );
    for (mode, rotation, around, after, baseline, picture_at) in [
        // The turned frame from 46.5 to 76.5 across and 20 to 80 down, its middle at 61.5, 50.
        (new, 90.0, [0.0; 4], 76.5, 80.0, (31.5, 35.0)),
        (older, -90.0, [0.0; 4], 76.5, 80.0, (31.5, 35.0)),
        // From 49.5 to 79.5 and 30 to 90, in a place from 46.5 to 83.5 and 20 to 110.
        (new, 90.0, around, 83.5, 110.0, (34.5, 45.0)),
        (new, 30.0, [0.0; 4], 106.5, 50.0, (46.5, 20.0)),
        (new, 30.0, around, 113.5, 80.0, (49.5, 30.0)),
        (old, 90.0, [0.0; 4], 106.5, 50.0, (46.5, 20.0)),
        (old, 90.0, around, 113.5, 80.0, (49.5, 30.0)),
    ] {
        let document = document_in(mode, |style, document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let object = InlineObject::new(
                ObjectContent::Picture(Picture::new(image).with_rotation(rotation)),
                Size::new(Pt(60.0), Pt(30.0)),
            )
            .with_effect_extent(effects(around));
            let line = Paragraph::new(style).with_inlines([
                Inline::text("AAAA ", style),
                Inline::Object(object),
                words(1, style),
            ]);
            vec![line.into()]
        });
        let (laid, report) = lay(&document);
        let page = &laid.pages[0];
        let text: Vec<(f64, f64)> = page
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
                _ => None,
            })
            .collect();
        let expected = [(20.0, baseline), (after, baseline)];
        assert_eq!(text, expected, "{mode:?} {rotation} {around:?}");
        assert_eq!(
            drawn_picture(page),
            (picture_at, (60.0, 30.0)),
            "{mode:?} {rotation} {around:?}"
        );
        let expected = of_upright_room(mode);
        assert_eq!(
            messages(&report),
            expected,
            "{mode:?} {rotation} {around:?}"
        );
    }
}

#[test]
fn an_aligned_picture_turned_by_a_quarter_stands_by_its_turned_frame() {
    // A picture of 60 by 30 at the right margin, at 280, and 35 below its paragraph: turned by a
    // quarter its frame is from 250 to 280 across and 40 to 100 down, 10 pt of which the text
    // keeps, so that lines of 220 beside it take 8 words, those of its own paragraph and of the
    // next one. An EMF picture is drawn upright, from 220 on.
    let (png, emf) = (ImageFormat::Png, ImageFormat::Emf);
    for (mode, format, drawn_at, counts) in [
        (
            CompatMode::Word2013,
            &png,
            (235.0, 55.0),
            Some([9, 8, 8, 8, 9]),
        ),
        (
            CompatMode::Word2010,
            &png,
            (235.0, 55.0),
            Some([9, 8, 8, 8, 9]),
        ),
        (CompatMode::Word2007, &png, (220.0, 55.0), None),
        (CompatMode::Word2013, &emf, (220.0, 55.0), None),
    ] {
        let document = document_in(mode, |style, document| {
            let image = document.add_image(ImageData::new(format.clone(), &b"not read here"[..]));
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image).with_rotation(90.0)),
                Size::new(Pt(60.0), Pt(30.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(HorizontalPlacement::Align(AnchorHorizontalAlign::Right)),
                VerticalAnchor::default().with_placement(VerticalPlacement::Offset(Pt(35.0))),
            )
            .with_wrap(Wrap::Square)
            .with_distances(Insets::default().with_left(Pt(10.0)));
            vec![
                paragraph(style, vec![Inline::anchored(object)], 17),
                paragraph(style, Vec::new(), 25),
            ]
        });
        let (laid, _) = lay(&document);
        let page = &laid.pages[0];
        assert_eq!(
            drawn_picture(page),
            (drawn_at, (60.0, 30.0)),
            "{mode:?} {format:?}"
        );
        if let Some(counts) = counts {
            let words: Vec<usize> = parts(page)
                .iter()
                .map(|part| part.2.split_whitespace().count())
                .collect();
            assert_eq!(words, counts, "{mode:?}");
        }
    }
}

#[test]
fn the_link_of_a_floating_picture_turned_by_a_quarter_is_over_its_turned_frame() {
    use crate::ir::LinkTarget;

    // The frame of 60 by 30 from 60 across and 55 down.
    let (png, emf) = (ImageFormat::Png, ImageFormat::Emf);
    for (mode, format, rotation, expected) in [
        (CompatMode::Word2013, &png, 90.0, (75.0, 40.0, 30.0, 60.0)),
        (CompatMode::Word2013, &png, 30.0, (60.0, 55.0, 60.0, 30.0)),
        (CompatMode::Word2007, &png, 90.0, (60.0, 55.0, 60.0, 30.0)),
        // Drawn upright.
        (CompatMode::Word2013, &emf, 90.0, (60.0, 55.0, 60.0, 30.0)),
    ] {
        let document = document_in(mode, |style, document| {
            let image = document.add_image(ImageData::new(format.clone(), &b"not read here"[..]));
            let object = AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image).with_rotation(rotation)),
                Size::new(Pt(60.0), Pt(30.0)),
                HorizontalAnchor::default()
                    .with_relative_to(HorizontalReference::Margin)
                    .with_placement(at(40.0)),
                VerticalAnchor::default().with_placement(VerticalPlacement::Offset(Pt(35.0))),
            )
            .with_effect_extent(effects([1.0, 2.0, 3.0, 4.0]));
            let linked = vec![
                Inline::link_start(LinkTarget::Uri("https://example.com/".into())),
                Inline::anchored(object),
                Inline::link_end(),
            ];
            vec![paragraph(style, linked, 3)]
        });
        let (laid, _) = lay(&document);
        let links: Vec<(f64, f64, f64, f64)> = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Link {
                    at, width, height, ..
                } => Some((at.x.0, at.y.0, width.0, height.0)),
                _ => None,
            })
            .collect();
        assert_eq!(links, [expected], "{mode:?} {format:?} {rotation}");
    }
}

/// How a picture stands in the text of [`with_picture`].
#[derive(Clone, Copy, Debug)]
enum Stands {
    InLine,
    /// Floating, 40 right of the margin and 35 below its paragraph.
    Wrapped(Wrap),
}

/// A document in the compatibility mode `mode` with a picture in `format` and of `size`, turned by
/// `rotation` degrees, among words, with `distances` at its left, top, right and bottom where it
/// floats. A polygon along its frame goes with text wrapped tight, and one around the middle
/// half of it with text wrapped through.
fn with_picture(
    mode: CompatMode,
    (format, rotation): (&ImageFormat, f64),
    size: (f64, f64),
    (stands, distances): (Stands, [f64; 4]),
) -> Document {
    use crate::ir::WrapPoint;

    document_in(mode, |style, document| {
        let image = document.add_image(ImageData::new(format.clone(), &b"not read here"[..]));
        let content = ObjectContent::Picture(Picture::new(image).with_rotation(rotation));
        let size = Size::new(Pt(size.0), Pt(size.1));
        let Stands::Wrapped(wrap) = stands else {
            let object = Inline::Object(InlineObject::new(content, size));
            let inlines = [words(12, style), object, words(12, style)];
            return vec![Paragraph::new(style).with_inlines(inlines).into()];
        };
        let (start, end) = match wrap {
            Wrap::Through => (0.25, 0.75),
            _ => (0.0, 1.0),
        };
        let corners = [(start, start), (start, end), (end, end), (end, start)];
        let polygon = corners.map(|(x, y)| WrapPoint::default().with_x(x).with_y(y));
        let outlined = matches!(wrap, Wrap::Tight | Wrap::Through);
        let object = AnchoredObject::new(
            content,
            size,
            HorizontalAnchor::default()
                .with_relative_to(HorizontalReference::Margin)
                .with_placement(at(40.0)),
            VerticalAnchor::default().with_placement(VerticalPlacement::Offset(Pt(35.0))),
        )
        .with_wrap(wrap)
        .with_distances(effects(distances))
        .with_wrap_polygon(polygon.into_iter().filter(|_| outlined));
        vec![paragraph(style, vec![Inline::anchored(object)], 60)]
    })
}

/// The letters `page` draws, each with its left edge and its baseline.
fn letters(page: &Page) -> Vec<(f64, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some(run),
            _ => None,
        })
        .flat_map(|run| {
            let clusters = run.clusters.iter().filter(|cluster| cluster.text == "A");
            let glyphs = clusters.flat_map(|cluster| &cluster.glyphs);
            glyphs.map(|glyph| (run.origin.x.0 + glyph.x.0, run.origin.y.0))
        })
        .collect()
}

#[test]
fn no_word_is_under_an_emf_or_wmf_picture_turned_by_a_quarter() {
    // They are drawn upright, so that they have the room of that frame: the text stands as
    // beside the same picture not turned. Under the upright frame of a PNG picture, which is
    // drawn turned, there is text in each of these places.
    let under = |page: &Page| {
        let ((x, y), (width, height)) = drawn_picture(page);
        letters(page)
            .into_iter()
            .filter(|&(left, baseline)| {
                left + 6.0 > x && left < x + width && baseline > y && baseline - 7.0 < y + height
            })
            .count()
    };
    for (stands, size) in [
        (Stands::InLine, (30.0, 60.0)),
        (Stands::Wrapped(Wrap::Square), (60.0, 30.0)),
        (Stands::Wrapped(Wrap::Tight), (60.0, 30.0)),
        (Stands::Wrapped(Wrap::TopAndBottom), (30.0, 100.0)),
    ] {
        let laid = |mode: CompatMode, format: &ImageFormat, rotation: f64| {
            let picture = (format, rotation);
            lay(&with_picture(mode, picture, size, (stands, [0.0; 4])))
        };
        for mode in [CompatMode::Word2013, CompatMode::Word2010] {
            for (format, rotation) in [
                (ImageFormat::Emf, 90.0),
                (ImageFormat::Emf, -90.0),
                (ImageFormat::Wmf, 90.0),
            ] {
                let (turned, report) = laid(mode, &format, rotation);
                let (upright, _) = laid(mode, &format, 0.0);
                let said = format!("{mode:?} {format:?} {rotation} {stands:?}");
                assert_eq!(turned.pages.len(), upright.pages.len(), "{said}");
                for (page, same) in turned.pages.iter().zip(&upright.pages) {
                    assert_eq!(letters(page), letters(same), "{said}");
                }
                let page = &turned.pages[0];
                assert_eq!(drawn_picture(page), drawn_picture(&upright.pages[0]));
                assert!(letters(page).len() > 60, "{said}");
                assert_eq!(under(page), 0, "{said}");
                assert_eq!(messages(&report), [""; 0], "{said}");
            }
            let (turned, _) = laid(mode, &ImageFormat::Png, 90.0);
            assert!(under(&turned.pages[0]) > 0, "{mode:?} {stands:?}");
        }
    }
}

#[test]
fn a_turned_picture_past_its_room_in_an_older_mode_is_reported() {
    // The frame of 60 by 30 turned by a quarter reaches 15 past the upright one above and
    // below, that of 30 by 60 at the left and right.
    let (wide, high) = ((60.0, 30.0), (30.0, 60.0));
    let square = Stands::Wrapped(Wrap::Square);
    let around = Stands::Wrapped(Wrap::TopAndBottom);
    for (stands, size, distances, expected) in [
        (Stands::InLine, wide, [0.0; 4], true),
        (square, wide, [0.0; 4], true),
        (square, high, [0.0; 4], true),
        (around, wide, [0.0; 4], true),
        // Its distances hold it, at each side.
        (square, wide, [0.0, 15.0, 0.0, 15.0], false),
        (square, wide, [15.0, 0.0, 15.0, 15.0], true),
        (square, wide, [15.0, 15.0, 15.0, 0.0], true),
        (square, high, [15.0, 0.0, 15.0, 0.0], false),
        (square, high, [0.0, 15.0, 15.0, 15.0], true),
        (square, high, [15.0, 15.0, 0.0, 15.0], true),
        // No text goes beside it.
        (around, high, [0.0; 4], false),
        // Text goes around its polygon, which turns with it, over the edges of the picture
        // where the polygon leaves them out; or keeps no room at all.
        (Stands::Wrapped(Wrap::Tight), wide, [0.0; 4], false),
        (Stands::Wrapped(Wrap::Through), wide, [0.0; 4], false),
        (Stands::Wrapped(Wrap::None), wide, [0.0; 4], false),
    ] {
        for mode in [
            CompatMode::Word2003,
            CompatMode::Word2007,
            CompatMode::Word2010,
        ] {
            let picture = (&ImageFormat::Png, 90.0);
            let (_, report) = lay(&with_picture(mode, picture, size, (stands, distances)));
            let named = messages(&report).iter().any(|it| it == MAY_COVER);
            assert_eq!(
                named,
                expected && mode != CompatMode::Word2010,
                "{mode:?} {stands:?} {size:?} {distances:?}"
            );
        }
    }
}
