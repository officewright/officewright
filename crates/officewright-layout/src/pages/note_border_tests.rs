//! Paragraph borders in notes (#1029): pages 300 pt wide with margins of 20, so a body from 20
//! to 280 across, of exact lines of 20 pt of the test font at 10 pt, whose baseline is 16 pt
//! below their top. A border of 0.5 pt 1 pt from the text is 0.48 pt wide and 0.96 pt away on
//! Word's grid, so it takes 1.44 pt; at the sides it stands 1.5 pt further out.

use officewright_core::{Color, PageSize, Pt};

use super::{Page, Paginated, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, Border, BorderStyle, BreakClear, Cell, ColorValue, Columns, Document,
    DocumentSettings, HeaderFooterSet, HorizontalAnchor, ImageData, ImageFormat, Indent, Inline,
    LineSpacing, Margins, Note, NoteKind, NoteSeparators, ObjectContent, PageSetup, Paragraph,
    ParagraphBorders, ParagraphProps, Picture, Row, RunFonts, RunStyle, RunStyleId, Section,
    Shading, Size, Spacing, Table, VerticalAnchor, VerticalPlacement, VerticalReference, Wrap,
};
use crate::report::LayoutReport;
use crate::shape::Shaper;
use crate::testing::{book, minimal};

/// The room of a border above or below its text, and how wide its line is.
const ROOM: f64 = 1.44;
const LINE: f64 = 0.48;
/// The outer edges of the borders at the sides of a paragraph as wide as the body.
const SIDES: (f64, f64) = (20.0 - 1.5 - ROOM, 280.0 + 1.5 + ROOM);

/// A page `height` pt high.
fn sheet(height: f64) -> PageSetup {
    PageSetup::new(PageSize::new(Pt(300.0), Pt(height))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0))
            .with_header(Pt(0.0))
            .with_footer(Pt(0.0)),
    )
}

/// Exact lines of 20 pt, `before` above and `after` below them, without widow control.
fn spaced(before: f64, after: f64) -> ParagraphProps {
    ParagraphProps::default()
        .with_widow_control(false)
        .with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(before))
                .with_after(Pt(after)),
        )
}

fn red() -> Border {
    Border::default()
        .with_style(BorderStyle::Single)
        .with_width(Pt(0.5))
        .with_space(Pt(1.0))
        .with_color(ColorValue::Rgb(Color::rgb(255, 0, 0)))
}

/// Red borders on all four sides, and between paragraphs of one box where `between`.
fn boxed(between: bool) -> ParagraphBorders {
    ParagraphBorders::default()
        .with_top(Some(red()))
        .with_bottom(Some(red()))
        .with_start(Some(red()))
        .with_end(Some(red()))
        .with_between(between.then(red))
}

/// A paragraph of `count` lines of `text`.
fn lines(style: RunStyleId, text: &str, count: usize, props: ParagraphProps) -> Block {
    let mut inlines = Vec::new();
    for line in 0..count {
        if line > 0 {
            inlines.push(Inline::line_break(BreakClear::None, style));
        }
        inlines.push(Inline::text(text, style));
    }
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
        .into()
}

/// A document of the section `setup` whose text is `text` lines of `A`, the last with the
/// references of notes of `kind`, one for each of `notes`, under a separator of one line that
/// `separators` may change.
fn noted(
    (setup, kind): (Section, NoteKind),
    text: usize,
    notes: &dyn Fn(RunStyleId) -> Vec<Vec<Block>>,
    separators: &dyn Fn(RunStyleId, NoteSeparators) -> NoteSeparators,
) -> Document {
    let mut document = Document::new(DocumentSettings::default());
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let line = |inline| -> Block {
        Paragraph::new(style)
            .with_props(spaced(0.0, 0.0))
            .with_inlines([inline])
            .into()
    };
    let plain = NoteSeparators::default()
        .with_separator([line(Inline::separator(style))])
        .with_continuation_separator([line(Inline::continuation_separator(style))]);
    document.set_note_separators(kind, separators(style, plain));
    let mut inlines = Vec::new();
    for at in 0..text {
        if at > 0 {
            inlines.push(Inline::line_break(BreakClear::None, style));
        }
        inlines.push(Inline::text("A", style));
    }
    for blocks in notes(style) {
        let note = document.add_note(Note::new(kind, blocks));
        inlines.push(Inline::note_reference(note, false, style));
    }
    let text = Paragraph::new(style)
        .with_props(spaced(0.0, 0.0))
        .with_inlines(inlines);
    document.add_section(setup.with_blocks([text.into()]));
    document
}

/// [`noted`] with footnotes under the plain separator.
fn footnoted(height: f64, text: usize, notes: &dyn Fn(RunStyleId) -> Vec<Vec<Block>>) -> Document {
    noted(
        (Section::new(sheet(height)), NoteKind::Footnote),
        text,
        notes,
        &|_, own| own,
    )
}

fn laid(document: &Document) -> (Paginated, LayoutReport) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let laid = paginate(document, &mut fonts, &mut shaper, 20).expect("pages");
    (laid, fonts.into_report())
}

/// What the report says of paragraph borders.
fn entries(report: &LayoutReport) -> Vec<String> {
    let messages = report.entries().iter().map(|entry| entry.message());
    messages
        .filter(|message| message.contains("paragraph borders"))
        .map(str::to_owned)
        .collect()
}

fn round(at: f64) -> f64 {
    (at * 1000.0).round() / 1000.0
}

/// What a page shows of the lines of text but `A` and of red borders, in points.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    /// The top of each line of text, from the top of the page.
    text: Vec<(String, f64)>,
    /// The top of each border across, and from where to where it goes.
    across: Vec<(f64, f64, f64)>,
    /// The first edge of each border down, and from where to where it goes, those that meet
    /// joined.
    down: Vec<(f64, f64, f64)>,
}

fn shown(page: &Page) -> Shown {
    let mut shown = Shown::default();
    let mut down: Vec<(f64, f64, f64)> = Vec::new();
    for item in &page.items {
        match item {
            DisplayItem::Glyphs(run) => {
                let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                if text.contains(['N', 'M', 'S']) {
                    shown.text.push((text, round(run.origin.y.0 - 16.0)));
                }
            }
            DisplayItem::Rect {
                at,
                width,
                height,
                color,
            } if *color == Color::rgb(255, 0, 0) => {
                if width.0 > height.0 {
                    assert!((height.0 - LINE).abs() < 1e-9, "{height:?}");
                    let ends = (round(at.x.0), round(at.x.0 + width.0));
                    shown.across.push((round(at.y.0), ends.0, ends.1));
                } else {
                    assert!((width.0 - LINE).abs() < 1e-9, "{width:?}");
                    let ends = (round(at.y.0), round(at.y.0 + height.0));
                    down.push((round(at.x.0), ends.0, ends.1));
                }
            }
            _ => {}
        }
    }
    shown.text.sort_by(|a, b| a.1.total_cmp(&b.1));
    shown.across.sort_by(|a, b| a.0.total_cmp(&b.0));
    down.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    for (x, from, to) in down {
        match shown.down.last_mut() {
            Some(last) if last.0 == x && (last.2 - from).abs() < 0.0015 => last.2 = to,
            _ => shown.down.push((x, from, to)),
        }
    }
    shown
}

fn pages(document: &Document) -> Vec<Shown> {
    let (laid, report) = laid(document);
    assert_eq!(entries(&report), Vec::<String>::new());
    laid.pages.iter().map(shown).collect()
}

/// What a page shows with `text`, borders across at `across`, all as wide as the body's, and
/// at the sides from and to each of `down`.
fn with(text: &[(&str, f64)], across: &[f64], down: &[(f64, f64)]) -> Shown {
    let (left, right) = (round(SIDES.0), round(SIDES.1));
    let side = |x: f64| {
        down.iter()
            .map(move |(from, to)| (x, round(*from), round(*to)))
    };
    Shown {
        text: text
            .iter()
            .map(|(text, y)| ((*text).to_owned(), round(*y)))
            .collect(),
        across: across.iter().map(|y| (round(*y), left, right)).collect(),
        down: side(left).chain(side(round(SIDES.1 - LINE))).collect(),
    }
}

#[test]
fn a_footnote_s_paragraph_draws_its_borders_and_keeps_their_room() {
    // On a body from 20 to 180: the note's box ends at its bottom, its line 1.44 pt above
    // that, and the border above the line 1.44 pt over it. Without borders the line stands
    // right at the bottom.
    let note = |borders: ParagraphBorders| {
        let document = footnoted(200.0, 1, &|style| {
            vec![vec![lines(
                style,
                "N",
                1,
                spaced(0.0, 0.0).with_borders(borders),
            )]]
        });
        pages(&document)
    };
    assert_eq!(
        note(boxed(false)),
        [with(
            &[("N", 180.0 - ROOM - 20.0)],
            &[180.0 - 20.0 - 2.0 * ROOM, 180.0 - LINE],
            &[(180.0 - 20.0 - 2.0 * ROOM, 180.0)]
        )]
    );
    assert_eq!(
        note(ParagraphBorders::default()),
        [with(&[("N", 160.0)], &[], &[])]
    );
}

#[test]
fn the_separator_and_the_text_above_make_room_for_the_borders_of_a_footnote() {
    // The body holds eight lines: six of text, the separator and the note's. With borders
    // the note needs 2.88 pt more, so that the last line of the text goes to the next page
    // with it.
    for (borders, first) in [(ParagraphBorders::default(), 6), (boxed(false), 5)] {
        let document = footnoted(200.0, 6, &|style| {
            vec![vec![lines(
                style,
                "N",
                1,
                spaced(0.0, 0.0).with_borders(borders),
            )]]
        });
        let (laid, _) = laid(&document);
        let held: Vec<usize> = laid
            .pages
            .iter()
            .map(|page| page.fragments.iter().map(|part| part.lines.len()).sum())
            .collect();
        let all = if first == 6 { vec![6] } else { vec![5, 1] };
        assert_eq!(held, all);
    }
}

#[test]
fn paragraphs_of_a_footnote_with_the_same_borders_share_one_box() {
    // Two lines 6 pt apart: the border between them below the first, in the room it takes
    // itself, or none and no room; those at the sides through the space between.
    let bottom = 180.0;
    for between in [true, false] {
        let props = spaced(0.0, 6.0).with_borders(boxed(between));
        let document = footnoted(200.0, 1, &|style| {
            vec![vec![
                lines(style, "N", 1, props.clone()),
                lines(
                    style,
                    "M",
                    1,
                    props.clone().with_spacing(spaced(0.0, 0.0).spacing()),
                ),
            ]]
        });
        let own = if between { ROOM } else { 0.0 };
        let second = bottom - ROOM - 20.0;
        let first = second - 6.0 - own - 20.0;
        let mut across = vec![first - ROOM];
        across.extend(between.then_some(first + 20.0 + 0.96));
        across.push(bottom - LINE);
        assert_eq!(
            pages(&document),
            [with(
                &[("N", first), ("M", second)],
                &across,
                &[(first - ROOM, bottom)]
            )],
            "{between}"
        );
    }
    // Other indents: a box each.
    let props = |start: f64| {
        let indent = Indent::default().with_start(Pt(start));
        spaced(0.0, 0.0)
            .with_borders(boxed(true))
            .with_indent(indent)
    };
    let document = footnoted(200.0, 1, &|style| {
        vec![vec![
            lines(style, "N", 1, props(0.0)),
            lines(style, "M", 1, props(9.0)),
        ]]
    });
    let page = &pages(&document)[0];
    let ys: Vec<f64> = page.across.iter().map(|line| line.0).collect();
    let second = bottom - ROOM - 20.0;
    let first = second - 2.0 * ROOM - 20.0;
    assert_eq!(
        ys,
        [first - ROOM, first + 20.96, second - ROOM, bottom - LINE].map(round)
    );
    let left: Vec<f64> = page.across.iter().map(|line| line.1).collect();
    assert_eq!(
        left,
        [SIDES.0, SIDES.0, SIDES.0 + 9.0, SIDES.0 + 9.0].map(round)
    );
}

#[test]
fn footnotes_with_the_same_borders_share_one_box_as_endnotes_do() {
    // Two notes of a line each, 6 pt apart, are drawn as the two paragraphs of one: a
    // hypothesis. Between them is the border between paragraphs of a box, or none, which takes
    // no room. Notes with other borders have a box each. Endnotes, in the text, are drawn
    // alike, whatever is above them.
    for (between, what, wanted) in [
        ((true, true), "a border between", (3, 2)),
        ((false, false), "none between", (2, 2)),
        ((true, false), "two boxes", (4, 4)),
    ] {
        let notes = |apart: bool| {
            move |style: RunStyleId| {
                let props = |after, between| spaced(0.0, after).with_borders(boxed(between));
                let (one, two) = (
                    lines(style, "N", 1, props(6.0, between.0)),
                    lines(style, "M", 1, props(0.0, between.1)),
                );
                if apart {
                    vec![vec![one], vec![two]]
                } else {
                    vec![vec![one, two]]
                }
            }
        };
        let two = pages(&footnoted(200.0, 1, &notes(true)));
        assert_eq!(two, pages(&footnoted(200.0, 1, &notes(false))), "{what}");
        let [page] = &two[..] else {
            panic!("{two:?}");
        };
        assert_eq!((page.across.len(), page.down.len()), wanted, "{page:?}");
        let ends = noted(
            (Section::new(sheet(200.0)), NoteKind::Endnote),
            1,
            &notes(true),
            &|_, own| own,
        );
        let ends = pages(&ends);
        // The same picture, moved.
        let by = page.text[0].1 - ends[0].text[0].1;
        let moved = |lines: &[(f64, f64, f64)], down: bool| -> Vec<(f64, f64, f64)> {
            let one = |&(a, b, c): &(f64, f64, f64)| {
                if down {
                    (a, round(b + by), round(c + by))
                } else {
                    (round(a + by), b, c)
                }
            };
            lines.iter().map(one).collect()
        };
        assert_eq!(moved(&ends[0].across, false), page.across);
        assert_eq!(moved(&ends[0].down, true), page.down);
    }
}

#[test]
fn a_footnote_cut_over_pages_draws_the_borders_of_what_each_page_holds() {
    // A body of eight lines from 20 to 180 with two lines of text, whose note of two
    // paragraphs of three lines, in one box, starts under the separator at 60: its first
    // border and three lines and the border between, 62.88 pt, leave 37.12 for one line of the
    // second. That has no border at the cut, on either page, but at the sides; its last two
    // lines and the border below them stand at the foot of page 2.
    let props = spaced(0.0, 0.0).with_borders(boxed(true));
    let note = |second: usize| {
        let props = props.clone();
        move |style: RunStyleId| {
            vec![vec![
                lines(style, "N", 3, props.clone()),
                lines(style, "M", second, props.clone()),
            ]]
        }
    };
    // The part on page 1 ends at the bottom of the body.
    let top = 180.0 - ROOM - 60.0 - ROOM - 20.0;
    let first = top + ROOM;
    let second = first + 60.0 + ROOM;
    assert_eq!(
        pages(&footnoted(200.0, 2, &note(3))),
        [
            with(
                &[
                    ("N", first),
                    ("N", first + 20.0),
                    ("N", first + 40.0),
                    ("M", second)
                ],
                &[top, first + 60.96],
                &[(top, 180.0)]
            ),
            with(
                &[("M", 180.0 - ROOM - 40.0), ("M", 180.0 - ROOM - 20.0)],
                &[180.0 - LINE],
                &[(180.0 - ROOM - 40.0, 180.0)]
            )
        ]
    );
    // With one more line of text no line of the second paragraph fits: page 1 ends with the
    // border between the two, and page 2 starts the box again with its top border.
    let first = 180.0 - ROOM - 60.0;
    let second = 180.0 - ROOM - 40.0;
    assert_eq!(
        pages(&footnoted(200.0, 3, &note(2))),
        [
            with(
                &[("N", first), ("N", first + 20.0), ("N", first + 40.0)],
                &[first - ROOM, 180.0 - LINE],
                &[(first - ROOM, 180.0)]
            ),
            with(
                &[("M", second), ("M", second + 20.0)],
                &[second - ROOM, 180.0 - LINE],
                &[(second - ROOM, 180.0)]
            )
        ]
    );
}

#[test]
fn the_border_below_a_footnote_takes_its_room_with_the_last_line() {
    // A body of eight lines and a note of four: with three lines of text and the separator
    // four lines fit, but not the border below the last, which goes on to the next page with
    // its line. The border above the first does the same.
    let below = ParagraphBorders::default().with_bottom(Some(red()));
    let above = ParagraphBorders::default().with_top(Some(red()));
    for (borders, across) in [
        (below, [vec![], vec![180.0 - LINE]]),
        (above, [vec![180.0 - 60.0 - ROOM], vec![]]),
    ] {
        let document = footnoted(200.0, 3, &|style| {
            vec![vec![lines(
                style,
                "N",
                4,
                spaced(0.0, 0.0).with_borders(borders),
            )]]
        });
        let pages = pages(&document);
        let held: Vec<usize> = pages.iter().map(|page| page.text.len()).collect();
        assert_eq!(held, [3, 1]);
        for (page, across) in pages.iter().zip(across) {
            let ys: Vec<f64> = page.across.iter().map(|line| line.0).collect();
            assert_eq!(ys, across.iter().copied().map(round).collect::<Vec<_>>());
            assert_eq!(page.down, []);
        }
    }
}

#[test]
fn a_footnote_cut_over_columns_draws_its_borders_in_each() {
    // Two columns of 120 pt, 20 apart: the note of six lines under five lines of text, the
    // separator and its border holds one line, and the other five stand at the foot of the
    // second column.
    let columns = Columns::default().with_count(2).with_spacing(Pt(20.0));
    let document = noted(
        (
            Section::new(sheet(200.0)).with_columns(columns),
            NoteKind::Footnote,
        ),
        5,
        &|style| {
            let props = spaced(0.0, 0.0).with_borders(boxed(false));
            vec![vec![lines(style, "N", 6, props)]]
        },
        &|_, own| own,
    );
    let pages = pages(&document);
    let [page] = &pages[..] else {
        panic!("{pages:?}");
    };
    let outer = 1.5 + ROOM;
    assert_eq!(
        page.across,
        [
            (
                round(160.0 - ROOM),
                round(20.0 - outer),
                round(140.0 + outer)
            ),
            (
                round(180.0 - LINE),
                round(160.0 - outer),
                round(280.0 + outer)
            ),
        ]
    );
    let (own, rest) = ((160.0 - ROOM, 180.0), (180.0 - ROOM - 100.0, 180.0));
    let sides = [
        (20.0 - outer, own),
        (140.0 + outer - LINE, own),
        (160.0 - outer, rest),
        (280.0 + outer - LINE, rest),
    ];
    let mut sides = sides.map(|(x, (from, to))| (round(x), round(from), round(to)));
    sides.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(page.down, sides);
}

#[test]
fn separators_and_continuation_notices_of_notes_draw_their_borders() {
    // The separator, the continuation separator and the notice `S`, each a line with a box of
    // its own, above a note of eight lines without borders that goes on: on page 1 the
    // separator's box, the note's lines and the notice's box down to the bottom of the body.
    let props = spaced(0.0, 0.0).with_borders(boxed(false));
    for kind in [NoteKind::Footnote, NoteKind::Endnote] {
        let bordered = |inline: Inline, style: RunStyleId| -> Block {
            Paragraph::new(style)
                .with_props(props.clone())
                .with_inlines([inline])
                .into()
        };
        let document = noted(
            (Section::new(sheet(200.0)), kind),
            1,
            &|style| vec![vec![lines(style, "N", 8, spaced(0.0, 0.0))]],
            &|style, own| {
                own.with_separator([bordered(Inline::separator(style), style)])
                    .with_continuation_separator([bordered(
                        Inline::continuation_separator(style),
                        style,
                    )])
                    .with_continuation_notice([bordered(Inline::text("S", style), style)])
            },
        );
        let pages = pages(&document);
        let texts: Vec<Vec<&str>> = pages
            .iter()
            .map(|page| page.text.iter().map(|(text, _)| text.as_str()).collect())
            .collect();
        // 160 pt less a line of text, and 22.88 for each of the two boxes: four lines.
        assert_eq!(
            texts,
            [vec!["N", "N", "N", "N", "S"], vec!["N"; 4]],
            "{kind:?}"
        );
        let [first, second] = &pages[..] else {
            panic!("{pages:?}");
        };
        // A box of one line right above the first line of the note and right below its last.
        let around = |page: &Shown, above: f64| {
            let (from, to) = (round(above - 20.0 - 2.0 * ROOM), round(above));
            let across: Vec<f64> = page.across.iter().map(|line| line.0).collect();
            assert!(across.contains(&from), "{kind:?}: {page:?}");
            assert!(across.contains(&round(above - LINE)), "{kind:?}: {page:?}");
            let sides = page
                .down
                .iter()
                .filter(|side| (side.1, side.2) == (from, to));
            assert_eq!(sides.count(), 2, "{kind:?}: {page:?}");
        };
        let top = |page: &Shown, at: usize| page.text[at].1;
        around(first, top(first, 0));
        around(first, top(first, 4) + 20.0 + ROOM);
        around(second, top(second, 0));
        assert_eq!(
            (first.across.len(), second.across.len()),
            (4, 2),
            "{kind:?}"
        );
        // The notice is right under the last line of the note.
        assert_eq!(
            top(first, 4),
            round(top(first, 3) + 20.0 + ROOM),
            "{kind:?}"
        );
    }
}

#[test]
fn a_separator_with_the_borders_of_the_first_footnote_shares_its_box() {
    // As above an endnote, where the two are paragraphs of the text: a hypothesis.
    let with = |between| spaced(0.0, 0.0).with_borders(boxed(between));
    let boxes = |rooms: f64, across: &[f64]| {
        let across: Vec<f64> = across.iter().copied().map(round).collect();
        (across, vec![round(rooms); 2])
    };
    for (separator, first, wanted) in [
        // One box with a border between the two, one without, and the note's alone.
        (
            with(true),
            with(true),
            boxes(40.0 + 3.0 * ROOM, &[-20.0 - 2.0 * ROOM, -LINE, 20.96]),
        ),
        (
            with(false),
            with(false),
            boxes(40.0 + 2.0 * ROOM, &[-20.0 - ROOM, 20.96]),
        ),
        (
            spaced(0.0, 0.0),
            with(true),
            boxes(20.0 + 2.0 * ROOM, &[-ROOM, 20.96]),
        ),
    ] {
        let shown = [NoteKind::Footnote, NoteKind::Endnote].map(|kind| {
            let document = noted(
                (Section::new(sheet(200.0)), kind),
                1,
                &|style| vec![vec![lines(style, "N", 1, first.clone())]],
                &|style, own| {
                    let line = Paragraph::new(style).with_props(separator.clone());
                    own.with_separator([line.with_inlines([Inline::separator(style)]).into()])
                },
            );
            let page = pages(&document).remove(0);
            let text = page.text[0].1;
            let across = page.across.iter().map(|line| round(line.0 - text));
            let down = page.down.iter().map(|side| round(side.2 - side.1));
            (across.collect::<Vec<_>>(), down.collect::<Vec<_>>())
        });
        assert_eq!(shown, [wanted.clone(), wanted]);
    }
}

#[test]
fn the_shading_of_footnotes_reaches_their_borders_and_goes_on_through_a_box() {
    // The fill goes from the border above to the one below through their spaces, and between
    // two paragraphs of one box, of one note or two, through the space between them.
    let grey = Color::rgb(200, 200, 200);
    let shading = Some(Shading::default().with_fill(ColorValue::Rgb(grey)));
    for apart in [false, true] {
        let document = footnoted(200.0, 1, &|style| {
            let one = |text, after| {
                let props = spaced(0.0, after).with_borders(boxed(true));
                lines(style, text, 1, props.with_shading(shading))
            };
            if apart {
                vec![vec![one("N", 6.0)], vec![one("M", 0.0)]]
            } else {
                vec![vec![one("N", 6.0), one("M", 0.0)]]
            }
        });
        let (laid, _) = laid(&document);
        let mut fills: Vec<(f64, f64)> = laid.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Rect {
                    at, height, color, ..
                } if *color == grey => Some((round(at.y.0), round(at.y.0 + height.0))),
                _ => None,
            })
            .collect();
        fills.sort_by(|a, b| a.0.total_cmp(&b.0));
        let second = 180.0 - ROOM - 20.0;
        let first = second - 6.0 - ROOM - 20.0;
        let wanted = [
            (first - 0.96, first + 20.96),
            (second - 6.0, second),
            (second, second + 20.96),
        ];
        assert_eq!(fills, wanted.map(|(a, b)| (round(a), round(b))), "{apart}");
    }
}

#[test]
fn a_table_in_a_footnote_stands_between_boxes_of_borders() {
    // A cell's paragraph draws its borders in the cell; the paragraphs above and below the
    // table, with the same borders, have a box each.
    let props = spaced(0.0, 0.0).with_borders(boxed(true));
    let document = footnoted(300.0, 1, &|style| {
        let cell = Cell::default().with_blocks([lines(style, "S", 1, props.clone())]);
        let table = Table::default()
            .with_grid([Pt(100.0)])
            .with_rows([Row::default().with_cells([cell])]);
        vec![vec![
            lines(style, "N", 1, props.clone()),
            table.into(),
            lines(style, "M", 1, props.clone()),
        ]]
    });
    let page = &pages(&document)[0];
    let tops: Vec<f64> = page.text.iter().map(|(_, y)| *y).collect();
    let last = 280.0 - ROOM - 20.0;
    let step = 20.0 + 2.0 * ROOM;
    assert_eq!(tops, [last - 2.0 * step, last - step, last].map(round));
    let wanted = tops.iter().flat_map(|top| [top - ROOM, top + 20.96]);
    let across: Vec<f64> = page.across.iter().map(|line| line.0).collect();
    assert_eq!(across, wanted.map(round).collect::<Vec<_>>());
}

#[test]
fn a_picture_of_a_bordered_footnote_is_placed_from_its_border_as_in_the_text() {
    // Positioned at the top of its paragraph, the picture stands at the top border of a
    // paragraph with 7 pt before it: 7 pt above the border. The same in a note as in the text.
    let picture = |document: &mut Document, style: RunStyleId| {
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let object = AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(10.0), Pt(10.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default()
                .with_relative_to(VerticalReference::Paragraph)
                .with_placement(VerticalPlacement::Offset(Pt(0.0))),
        );
        let props = spaced(7.0, 0.0).with_borders(boxed(false));
        let text = [
            Inline::anchored(object.with_wrap(Wrap::None)),
            Inline::text("N", style),
        ];
        let bordered = Paragraph::new(style).with_props(props).with_inlines(text);
        vec![lines(style, "M", 1, spaced(0.0, 0.0)), bordered.into()]
    };
    let mut places = Vec::new();
    for in_note in [true, false] {
        let mut document = Document::new(DocumentSettings::default());
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let mut blocks = picture(&mut document, style);
        if in_note {
            let note = document.add_note(Note::new(NoteKind::Footnote, blocks));
            let reference = Inline::note_reference(note, false, style);
            let text = Paragraph::new(style).with_inlines([reference]);
            blocks = vec![text.into()];
        }
        document.add_section(Section::new(sheet(300.0)).with_blocks(blocks));
        let (laid, _) = laid(&document);
        let page = &laid.pages[0];
        let images = page.floats.iter().flat_map(|float| &float.items);
        let top = images.chain(&page.items).find_map(|item| match item {
            DisplayItem::Image(image) => Some(image.at.y.0),
            _ => None,
        });
        let text = shown(page).text;
        places.push(round(top.expect("a picture") - text[1].1));
    }
    assert_eq!(places, [-7.0 - ROOM; 2].map(round));
}

#[test]
fn a_border_beside_a_footnote_s_paragraph_is_reported_as_elsewhere() {
    let document = footnoted(200.0, 1, &|style| {
        let borders = ParagraphBorders::default().with_bar(Some(red()));
        vec![vec![lines(
            style,
            "N",
            1,
            spaced(0.0, 0.0).with_borders(borders),
        )]]
    });
    let (_, report) = laid(&document);
    assert_eq!(
        entries(&report),
        ["paragraph borders are not drawn yet beside the paragraph (w:bar)"]
    );
}

#[test]
fn endnotes_that_go_on_keep_the_room_of_their_borders_for_the_notice() {
    // Text of a line, the separator and a note of three paragraphs, each a box of its own
    // line, 22.88 pt high: 120 pt under the separator hold all without the borders and five
    // lines more, but not six boxes, so that the notice takes its room on page 1.
    let notes = |count: usize| {
        move |style: RunStyleId| {
            let one = |at: usize| {
                // Another indent for each, so that no two share a box.
                let indent = Indent::default().with_end(Pt(at as f64));
                let props = spaced(0.0, 0.0).with_borders(boxed(false));
                lines(style, "N", 1, props.with_indent(indent))
            };
            vec![(0..count).map(one).collect()]
        }
    };
    let held = |count: usize, high: f64, notice: usize| {
        let notice = |style| [lines(style, "S", notice, spaced(0.0, 0.0))];
        let document = noted(
            (Section::new(sheet(high)), NoteKind::Endnote),
            1,
            &notes(count),
            &|style, own| own.with_continuation_notice(notice(style)),
        );
        let pages = pages(&document);
        let texts = pages.iter().map(|page| {
            let texts = page.text.iter().map(|(text, _)| text.as_str());
            texts.collect::<String>()
        });
        texts.collect::<Vec<_>>()
    };
    // Five take 114.4 pt; the border below the last takes no room, so that six would need
    // 135.84.
    assert_eq!(held(5, 200.0, 1), ["NNNNN"]);
    assert_eq!(held(6, 200.0, 1), ["NNNNS", "NN"]);
    // Two need 44.32 pt, 1.44 of it for each of the first one's two borders and for the top
    // one of the second: 43.5 pt under the separator are too few, 44.4 enough.
    assert_eq!(held(2, 123.5, 1), ["NS", "N"]);
    assert_eq!(held(2, 124.4, 1), ["NN"]);
    // Whether all fit is known from the first of them on. Five need 112.96 pt: where that is
    // 0.66 too much, a notice of two lines takes its room under the third, since under the
    // fourth, 91.52 pt down, there is none left for it.
    assert_eq!(held(5, 192.3, 2), ["NNNSS", "NN"]);
    assert_eq!(held(5, 193.0, 2), ["NNNNN"]);
}

#[test]
fn borders_of_several_lines_are_nested_frames_across_footnotes_too() {
    // A border between two paragraphs of a box closes the inner frame of each, in one note as
    // between two whose paragraphs share the box.
    let line = |style| Some(red().with_style(style));
    for style in [BorderStyle::Double, BorderStyle::Triple] {
        let borders = ParagraphBorders::default()
            .with_top(line(style))
            .with_bottom(line(style))
            .with_between(line(style))
            .with_start(line(style))
            .with_end(line(style));
        let one = |own: RunStyleId| lines(own, "N", 1, spaced(0.0, 0.0).with_borders(borders));
        let rects = |document: &Document| -> Vec<[i64; 4]> {
            let (laid, _) = laid(document);
            let items = laid.pages.iter().flat_map(|page| &page.items);
            let rects = items.filter_map(|item| match item {
                DisplayItem::Rect {
                    at, width, height, ..
                } => Some([at.x, at.y, *width, *height].map(|of| (of.0 * 1000.0).round() as i64)),
                _ => None,
            });
            let mut rects: Vec<_> = rects.collect();
            rects.sort_unstable();
            rects
        };
        let whole = rects(&footnoted(500.0, 1, &|own| vec![vec![one(own), one(own)]]));
        let apart = rects(&footnoted(500.0, 1, &|own| {
            vec![vec![one(own)], vec![one(own)]]
        }));
        assert_eq!(whole, apart, "{style:?}");
        // Each line across and, for both paragraphs, down either side.
        let count = if style == BorderStyle::Double { 2 } else { 3 };
        assert_eq!(whole.len(), 3 * count + 4 * count, "{style:?}");
        // The inner lines at the left, the last of their borders: that of the upper paragraph
        // from the top border's inner line to the first line of the border between, past its
        // text and 0.96 pt above and below it; that of the lower one from under the last line
        // of the border between, which its text follows, to the bottom border's inner line.
        let left = 20.0 - 1.5 - 0.96 - LINE;
        let whole_of = |at: f64| (at * 1000.0).round() as i64;
        let inner = whole
            .iter()
            .filter(|rect| rect[0] == whole_of(left) && rect[2] == whole_of(LINE));
        let high: Vec<i64> = inner.map(|rect| rect[3]).collect();
        let wanted = [20.0 + 2.0 * 0.96 + 2.0 * LINE, 20.0 + 0.96 + LINE];
        assert_eq!(high, wanted.map(whole_of), "{style:?}");
    }
}

#[test]
fn a_box_is_closed_where_a_footnote_is_cut_between_two_of_its_paragraphs() {
    // Three lines of text and the separator leave 80 pt of the body, which ends at 180, for a
    // note of two paragraphs in one box of borders of several lines: only the first fits. As
    // where a page ends in the text, every line of the border below it reaches the outer edges
    // of the side borders, and all of theirs its end.
    for (style, count) in [(BorderStyle::Double, 2), (BorderStyle::Triple, 3)] {
        let line = Some(red().with_style(style));
        let borders = ParagraphBorders::default()
            .with_top(line)
            .with_bottom(line)
            .with_between(line)
            .with_start(line)
            .with_end(line);
        let props = spaced(0.0, 0.0).with_borders(borders);
        let (laid, _) = laid(&footnoted(200.0, 3, &|own| {
            vec![vec![
                lines(own, "N", 3, props.clone()),
                lines(own, "M", 2, props.clone()),
            ]]
        }));
        assert_eq!(laid.pages.len(), 2, "{style:?}");
        let mut across = Vec::new();
        let mut down = Vec::new();
        for item in &laid.pages[0].items {
            match item {
                DisplayItem::Rect {
                    at,
                    width,
                    height,
                    color,
                } if *color == Color::rgb(255, 0, 0) => {
                    if width.0 > height.0 {
                        across.push((round(at.y.0), round(at.x.0), round(at.x.0 + width.0)));
                    } else {
                        down.push(round(at.y.0 + height.0));
                    }
                }
                _ => {}
            }
        }
        across.sort_by(|a, b| a.0.total_cmp(&b.0));
        // From the last line up, one every two widths of a line.
        let out = 1.5 + 0.96 + f64::from(2 * count - 1) * LINE;
        let wanted: Vec<_> = (0..count)
            .rev()
            .map(|at| {
                let y = 180.0 - LINE - 2.0 * LINE * f64::from(at);
                (round(y), round(20.0 - out), round(280.0 + out))
            })
            .collect();
        let count = wanted.len();
        assert_eq!(across.len(), 2 * count, "{style:?}");
        assert_eq!(across[count..], wanted, "{style:?}");
        assert_eq!(down, vec![180.0; 2 * count], "{style:?}");
    }
}

#[test]
fn a_footnote_draws_its_borders_as_a_header_does() {
    // Stacks of paragraphs with borders, indents and spaces taken at random: what a note
    // draws is what a header does, whose first border is as far from the first line.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut pick = |count: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % count
    };
    for round_of in 0..300 {
        let mut props = Vec::new();
        for at in 0..1 + pick(5) {
            let borders = match pick(4) {
                0 => ParagraphBorders::default(),
                1 => boxed(false),
                2 => boxed(true),
                _ => ParagraphBorders::default().with_bottom(Some(red())),
            };
            let before = if at == 0 { 0.0 } else { pick(3) as f64 * 4.0 };
            let indent = Indent::default().with_start(Pt(pick(2) as f64 * 9.0));
            let own = spaced(before, pick(3) as f64 * 5.0);
            props.push(own.with_borders(borders).with_indent(indent));
        }
        let blocks = |style: RunStyleId| -> Vec<Block> {
            let one = |props: &ParagraphProps| lines(style, "N", 1, props.clone());
            props.iter().map(one).collect()
        };
        let note = footnoted(500.0, 1, &|style| vec![blocks(style)]);
        let mut header = Document::new(DocumentSettings::default());
        let style = header.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        header.add_section(
            Section::new(sheet(500.0))
                .with_headers(HeaderFooterSet::default().with_primary(blocks(style)))
                .with_blocks([lines(style, "A", 1, spaced(0.0, 0.0))]),
        );
        let from_first = |document: &Document| {
            let page = pages(document).remove(0);
            let top = page.text[0].1;
            // In hundredths, as the two start at other places of the page.
            let whole = |at: f64| ((at - top) * 100.0).round() as i64;
            let text: Vec<i64> = page.text.iter().map(|(_, y)| whole(*y)).collect();
            let across = page
                .across
                .iter()
                .map(|line| (whole(line.0), line.1 as i64));
            let down = page
                .down
                .iter()
                .map(|side| (side.0 as i64, whole(side.1), whole(side.2)));
            let mut down: Vec<_> = down.collect();
            down.sort_unstable();
            (text, across.collect::<Vec<_>>(), down)
        };
        assert_eq!(
            from_first(&note),
            from_first(&header),
            "{round_of}: {props:?}"
        );
    }
}
