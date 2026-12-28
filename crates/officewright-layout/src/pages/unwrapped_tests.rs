//! Text boxes that do not wrap their text (`TextBox::wraps_text`): pages of 300 by 200 pt with
//! margins of 20, and exact lines of 20 pt of the test font at 10 pt, whose `A` is 6 pt and
//! space 2.5 pt. A line's baseline is 16 pt below its top.

use officewright_core::{Color, PageSize, Pt};

use super::paginate;
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    Alignment, AnchoredObject, Block, Border, BreakClear, ColorValue, CompatMode, Document,
    DocumentSettings, HorizontalAnchor, HorizontalPlacement, HorizontalReference, Indent, Inline,
    Insets, Level, LevelTextPart, LineSpacing, ListDefinition, ListInstance, ListItem, Margins,
    ObjectContent, PageSetup, Paragraph, ParagraphBorders, ParagraphProps, PositionTab,
    PositionTabAlignment, RunFonts, RunStyle, RunStyleId, Section, Shading, Size, Spacing, TabKind,
    TabLeader, TabStop, TextBox, TextBoxFit, VerticalAnchor, VerticalPlacement, VerticalReference,
};
use crate::shape::Shaper;
use crate::testing::{book, minimal};

/// Eight `A` and the seven spaces between them: 65.5 pt.
const LONG: &str = "A A A A A A A A";

/// What a page draws, one string for each item.
type Drawn = Vec<String>;

/// A document in the compatibility mode `mode` whose one paragraph anchors a box `width` wide
/// and 50 pt high, 100 pt from the page's left edge and 40 from its top. Insets of 10 pt on
/// the left and 5 pt on the other sides leave the text the room from 110 on that is `width`
/// less 15 pt wide; its first line's baseline is at 61. A box that `make` gives insets of its
/// own keeps them.
fn boxed(
    mode: CompatMode,
    width: f64,
    make: impl FnOnce(RunStyleId, &mut Document) -> TextBox,
) -> Document {
    let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let text_box = make(style, &mut document);
    let insets = Insets::default()
        .with_left(Pt(10.0))
        .with_top(Pt(5.0))
        .with_right(Pt(5.0))
        .with_bottom(Pt(5.0));
    let text_box = if text_box.insets() == TextBox::new().insets() {
        text_box.with_insets(insets)
    } else {
        text_box
    };
    let object = AnchoredObject::new(
        ObjectContent::text_box(text_box),
        Size::new(Pt(width), Pt(50.0)),
        HorizontalAnchor::default()
            .with_relative_to(HorizontalReference::Page)
            .with_placement(HorizontalPlacement::Offset(Pt(100.0))),
        VerticalAnchor::default()
            .with_relative_to(VerticalReference::Page)
            .with_placement(VerticalPlacement::Offset(Pt(40.0))),
    );
    let anchor = Paragraph::new(style).with_inlines([Inline::anchored(object)]);
    let setup = PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(
        Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0)),
    );
    document.add_section(Section::new(setup).with_blocks([Block::from(anchor)]));
    document
}

/// What the one page of `document` draws, a run of glyphs by its text and where it and each of
/// its glyphs start, and the messages of the report.
fn draw(document: &Document) -> (Drawn, Vec<String>) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let laid = paginate(document, &mut fonts, &mut shaper, 10).expect("pages");
    assert_eq!(laid.pages.len(), 1);
    let round = |value: f64| (value * 1000.0).round() / 1000.0;
    let drawn = laid.pages[0]
        .items
        .iter()
        .map(|item| match item {
            DisplayItem::Glyphs(run) => {
                let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                let glyphs = run.clusters.iter().flat_map(|cluster| &cluster.glyphs);
                let glyphs: Vec<f64> = glyphs.map(|glyph| round(glyph.x.0)).collect();
                let (x, y) = (round(run.origin.x.0), round(run.origin.y.0));
                format!("{text} at {x} {y}: {glyphs:?}")
            }
            DisplayItem::Leader(leader) => {
                let (at, width) = (leader.run.origin, round(leader.width.0));
                format!("leader at {} {}: {width}", round(at.x.0), round(at.y.0))
            }
            DisplayItem::Rect {
                at, width, height, ..
            } => format!("rect {} {} {} {}", at.x.0, at.y.0, width.0, height.0),
            DisplayItem::PushClip { at, width, height } => {
                format!("clip {} {} {} {}", at.x.0, at.y.0, width.0, height.0)
            }
            DisplayItem::PopClip => "end clip".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    let entries = fonts.into_report();
    let messages = entries.entries().iter();
    (
        drawn,
        messages.map(|entry| entry.message().to_owned()).collect(),
    )
}

/// The text each run of `drawn` shows, and where it starts.
fn places(drawn: &[String]) -> Vec<&str> {
    drawn
        .iter()
        .map(|item| item.split(": ").next().unwrap())
        .collect()
}

/// Exact lines of 20 pt without space around them.
fn exact() -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(0.0))
            .with_after(Pt(0.0)),
    )
}

fn paragraph(style: RunStyleId, props: ParagraphProps, inlines: Vec<Inline>) -> Block {
    Paragraph::new(style)
        .with_props(props)
        .with_inlines(inlines)
        .into()
}

/// A box of one paragraph of `text`, aligned as `alignment` says.
fn aligned(style: RunStyleId, alignment: Alignment, text: &str) -> TextBox {
    let props = exact().with_alignment(alignment);
    TextBox::new().with_blocks([paragraph(style, props, vec![Inline::text(text, style)])])
}

const MODES: [CompatMode; 3] = [
    CompatMode::Word2007,
    CompatMode::Word2010,
    CompatMode::Word2013,
];

#[test]
fn text_that_does_not_wrap_is_one_line_placed_by_the_insets_of_its_box() {
    // The room is 45 pt wide, from 110 to 155. The long line is 65.5 pt, so centred it starts
    // 10.25 pt before the room and at the end 20.5 pt before it; `A A` is 14.5 pt.
    let cases = [
        (Alignment::Start, 110.0, 110.0),
        (Alignment::Center, 99.75, 125.25),
        (Alignment::End, 89.5, 140.5),
        (Alignment::Both, 110.0, 110.0),
        (Alignment::Distribute, 110.0, 110.0),
    ];
    for mode in MODES {
        // The line's own spaces, whatever the alignment.
        let glyphs = |text: &str| -> Vec<f64> {
            let advance = |c| if c == 'A' { 6.0 } else { 2.5 };
            let mut x = 0.0;
            text.chars()
                .map(|c| {
                    let start = x;
                    x += advance(c);
                    start
                })
                .collect()
        };
        for (alignment, long, short) in cases {
            for (text, start) in [(LONG, long), ("A A", short)] {
                let document = boxed(mode, 60.0, |style, _| {
                    aligned(style, alignment, text).with_wraps_text(false)
                });
                let expected = format!("{text} at {start} 61: {:?}", glyphs(text));
                let (drawn, report) = draw(&document);
                assert_eq!(drawn, [expected], "{mode:?} {alignment:?}");
                assert!(report.is_empty(), "{report:?}");
            }
        }
    }
}

#[test]
fn a_text_box_wraps_its_text_unless_it_says_otherwise() {
    let document = boxed(CompatMode::Word2013, 60.0, |style, _| {
        aligned(style, Alignment::Start, LONG)
    });
    // Five `A` and four spaces take 40 of the 45 pt.
    let (drawn, _) = draw(&document);
    assert_eq!(
        places(&drawn),
        ["A A A A A at 110 61", "  at 150 61", "A A A at 110 81"]
    );
}

#[test]
fn a_line_break_ends_a_line_of_text_that_does_not_wrap_and_stretches_none() {
    for alignment in [Alignment::Both, Alignment::Start] {
        for mode in MODES {
            let document = boxed(mode, 60.0, |style, _| {
                let inlines = vec![
                    Inline::text("A A", style),
                    Inline::line_break(BreakClear::None, style),
                    Inline::text(LONG, style),
                    Inline::line_break(BreakClear::None, style),
                    Inline::text("A A", style),
                ];
                let props = exact().with_alignment(alignment);
                TextBox::new()
                    .with_blocks([paragraph(style, props, inlines)])
                    .with_wraps_text(false)
                    .with_fit(TextBoxFit::RunsOn)
            });
            let (drawn, _) = draw(&document);
            let short = "[0.0, 6.0, 8.5]";
            let long = &drawn[1];
            assert_eq!(drawn[0], format!("A A at 110 61: {short}"), "{mode:?}");
            assert!(long.starts_with(&format!("{LONG} at 110 81: [0.0, 6.0, 8.5,")));
            assert!(long.ends_with(" 59.5]"), "{long}");
            assert_eq!(drawn[2], format!("A A at 110 101: {short}"), "{mode:?}");
        }
    }
}

/// Text from the left inset on that does not wrap is laid out as in a box with room for all of
/// it: its tabs go to their stops past the side of the box, with their leaders.
#[test]
fn text_that_does_not_wrap_is_laid_out_as_in_a_box_wide_enough_for_it() {
    let stop = |position, kind| {
        TabStop::default()
            .with_position(Pt(position))
            .with_kind(kind)
            .with_leader(TabLeader::Dot)
    };
    type Make = fn(RunStyleId, &mut Document) -> (ParagraphProps, Option<ListItem>, Vec<Inline>);
    let tabbed: Make = |style, _| {
        let words = ["A", "AA", "AAAA", "A", "AA"];
        let inlines = words
            .iter()
            .flat_map(|word| [Inline::text(*word, style), Inline::tab(style)])
            .collect();
        (ParagraphProps::default(), None, inlines)
    };
    let hanging: Make = |style, _| {
        let indent = Indent::default()
            .with_start(Pt(40.0))
            .with_first_line(Pt(-40.0));
        let inlines = vec![
            Inline::text("A", style),
            Inline::tab(style),
            Inline::text(LONG, style),
        ];
        (ParagraphProps::default().with_indent(indent), None, inlines)
    };
    let listed: Make = |style, document| {
        // The label is wider than the room, and its tab goes to the text's indent past it.
        let indent = Indent::default()
            .with_start(Pt(80.0))
            .with_first_line(Pt(-80.0));
        let level = Level::default().with_text([LevelTextPart::Literal("AAAAAAAAA".into())]);
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let list = document.add_list_instance(ListInstance::new(list));
        (
            ParagraphProps::default().with_indent(indent),
            Some(ListItem::new(list, 0, style)),
            vec![Inline::text(LONG, style)],
        )
    };
    let hyphens: Make = |style, _| {
        let inlines = vec![
            Inline::text("AAAAA", style),
            Inline::soft_hyphen(style),
            Inline::text("AAAAAAAAAAAAAA", style),
            Inline::no_break_hyphen(style),
            Inline::text("AAAA", style),
        ];
        (ParagraphProps::default(), None, inlines)
    };
    let nothing: Make = |_, _| (ParagraphProps::default(), None, Vec::new());
    let stops: [(&str, Vec<TabStop>); 5] = [
        ("no stop", Vec::new()),
        ("start", vec![stop(100.0, TabKind::Start)]),
        ("end", vec![stop(100.0, TabKind::End)]),
        (
            "centre and decimal",
            vec![stop(70.0, TabKind::Center), stop(120.0, TabKind::Decimal)],
        ),
        (
            "in the room and past it",
            vec![stop(30.0, TabKind::End), stop(90.0, TabKind::End)],
        ),
    ];
    let paragraphs = [
        ("tabs", tabbed),
        ("a hanging indent", hanging),
        ("a list label", listed),
        ("hyphens", hyphens),
        ("nothing", nothing),
    ];
    for mode in MODES {
        for (name, make) in paragraphs {
            for (kind, stops) in &stops {
                let of = |width: f64, wraps: bool| {
                    let document = boxed(mode, width, |style, document| {
                        let (props, list, inlines) = make(style, document);
                        let props = props
                            .with_spacing(exact().spacing())
                            .with_tabs(stops.iter().copied());
                        let first = Paragraph::new(style)
                            .with_props(props)
                            .with_list(list)
                            .with_inlines(inlines);
                        TextBox::new()
                            .with_blocks([first.into(), paragraph(style, exact(), vec![])])
                            .with_wraps_text(wraps)
                            .with_fit(TextBoxFit::RunsOn)
                    });
                    draw(&document).0
                };
                let (narrow, wide) = (of(60.0, false), of(1000.0, true));
                assert_eq!(narrow, wide, "{mode:?} {name}, {kind}");
                assert_eq!(narrow.is_empty(), name == "nothing");
                let wrapped = of(60.0, true);
                assert_eq!(
                    wrapped == wide,
                    name == "nothing",
                    "{mode:?} {name}, {kind}"
                );
            }
        }
    }
}

#[test]
fn an_absolute_position_tab_goes_by_the_box_and_takes_no_room_past_its_place() {
    // Its places go by the room of 45 pt: the middle at 132.5, the end at 155. After `LONG`,
    // which ends at 175.5, no tab takes room, and none starts a line.
    let tab = |alignment| PositionTab::default().with_alignment(alignment);
    let cases = [
        ("A", PositionTabAlignment::Center, 129.5),
        ("A", PositionTabAlignment::End, 149.0),
        (LONG, PositionTabAlignment::Start, 175.5),
        (LONG, PositionTabAlignment::Center, 175.5),
        (LONG, PositionTabAlignment::End, 175.5),
    ];
    for mode in MODES {
        for (before, alignment, after) in cases {
            let document = boxed(mode, 60.0, |style, _| {
                let inlines = vec![
                    Inline::text(before, style),
                    Inline::position_tab(tab(alignment), style),
                    Inline::text("Á", style),
                ];
                TextBox::new()
                    .with_blocks([paragraph(style, exact(), inlines)])
                    .with_wraps_text(false)
            });
            let (drawn, _) = draw(&document);
            let expected = [format!("{before} at 110 61"), format!("Á at {after} 61")];
            assert_eq!(places(&drawn), expected, "{mode:?} {alignment:?}");
        }
    }
}

#[test]
fn text_that_does_not_wrap_goes_by_insets_that_leave_no_room_too() {
    // The left inset is at 150 and the right one at 120: the text ends at the right one, and
    // centred its middle is halfway between them. A text that wraps has no room at 150, and
    // each character is a line there.
    for (alignment, start) in [
        (Alignment::Start, 150.0),
        (Alignment::Center, 102.25),
        (Alignment::End, 54.5),
    ] {
        let document = |wraps, text: &str| {
            boxed(CompatMode::Word2013, 60.0, |style, _| {
                let insets = Insets::default()
                    .with_left(Pt(50.0))
                    .with_top(Pt(5.0))
                    .with_right(Pt(40.0));
                aligned(style, alignment, text)
                    .with_insets(insets)
                    .with_wraps_text(wraps)
            })
        };
        let (drawn, _) = draw(&document(false, LONG));
        assert_eq!(places(&drawn), [format!("{LONG} at {start} 61")]);
        let (drawn, _) = draw(&document(true, "AA"));
        assert_eq!(places(&drawn)[0], "A at 150 61", "{alignment:?}");
    }
    // Text that wraps has a room of no width there, whose end is at 150 too: a tab to it from
    // an indent before the inset ends the text after it there.
    let document = boxed(CompatMode::Word2013, 60.0, |style, _| {
        let end = PositionTab::default().with_alignment(PositionTabAlignment::End);
        let inlines = vec![
            Inline::text("A", style),
            Inline::position_tab(end, style),
            Inline::text("Á", style),
        ];
        let props = exact().with_indent(Indent::default().with_start(Pt(-20.0)));
        TextBox::new()
            .with_blocks([paragraph(style, props, inlines)])
            .with_insets(Insets::default().with_left(Pt(50.0)).with_right(Pt(40.0)))
            .with_fit(TextBoxFit::RunsOn)
    });
    let (drawn, _) = draw(&document);
    assert_eq!(places(&drawn), ["A at 130 56", "Á at 144 56"]);
}

#[test]
fn the_shading_and_borders_of_text_that_does_not_wrap_keep_to_the_room_of_its_box() {
    // As wide as those of wrapped text, whether the insets leave 45 pt or none.
    let of = |insets: Insets, wraps: bool, text: &str| {
        let document = boxed(CompatMode::Word2013, 60.0, |style, _| {
            let border = Border::default().with_width(Pt(1.0));
            let borders = ParagraphBorders::default()
                .with_top(Some(border))
                .with_start(Some(border))
                .with_bottom(Some(border))
                .with_end(Some(border));
            let fill = Color::rgb(200, 200, 200);
            let shading = Shading::default().with_fill(ColorValue::Rgb(fill));
            let props = exact().with_borders(borders).with_shading(Some(shading));
            TextBox::new()
                .with_blocks([paragraph(style, props, vec![Inline::text(text, style)])])
                .with_insets(insets)
                .with_wraps_text(wraps)
                .with_fit(TextBoxFit::RunsOn)
        });
        let (drawn, _) = draw(&document);
        let (rects, text): (Drawn, Drawn) =
            drawn.into_iter().partition(|item| item.starts_with("rect"));
        assert_eq!(text.len(), 1, "{text:?}");
        rects
    };
    let none = Insets::default().with_left(Pt(50.0)).with_right(Pt(40.0));
    for insets in [Insets::default(), none] {
        let wrapped = of(insets, true, "A");
        assert_eq!(wrapped.len(), 5, "{wrapped:?}");
        assert_eq!(of(insets, false, "A"), wrapped);
        assert_eq!(of(insets, false, LONG), wrapped);
    }
}

#[test]
fn a_frame_is_fitted_to_the_height_of_text_that_does_not_wrap_and_keeps_its_width() {
    // Three paragraphs of a line each, 60 pt and the insets of 5 above and below them.
    let of = |fit| {
        let document = boxed(CompatMode::Word2013, 60.0, |style, _| {
            let line = || paragraph(style, exact(), vec![Inline::text(LONG, style)]);
            TextBox::new()
                .with_blocks([line(), line(), line()])
                .with_wraps_text(false)
                .with_fill(Some(Color::rgb(200, 200, 200)))
                .with_fit(fit)
        });
        draw(&document)
    };
    let lines = [61, 81, 101].map(|y| format!("{LONG} at 110 {y}"));
    let (drawn, report) = of(TextBoxFit::ToText);
    assert_eq!(drawn[0], "rect 100 40 60 70");
    assert_eq!(places(&drawn[1..]), lines);
    assert!(report.is_empty(), "{report:?}");
    // As high as written, the box cuts the text off at its bottom inset, 85 down the page, and
    // not at its sides.
    let (drawn, report) = of(TextBoxFit::Cut);
    assert_eq!(drawn[0], "rect 100 40 60 50");
    let clip = drawn[1].strip_prefix("clip ").expect("a clip");
    let clip: Vec<f64> = clip.split(' ').map(|n| n.parse().unwrap()).collect();
    assert!(clip[0] < 0.0 && clip[0] + clip[2] > 300.0, "{clip:?}");
    assert_eq!(clip[1] + clip[3], 85.0);
    assert_eq!(places(&drawn[2..5]), lines);
    assert_eq!(
        report,
        ["text taller than its text box is cut off at the box's bottom inset"]
    );
}

#[test]
fn text_that_does_not_wrap_is_reported_where_it_runs_off_the_page() {
    // The page is 300 pt wide and the box from 100 to 160: 31 `A` from 110 on end at 296 and
    // 32 at 302; ended at 155 the 25 `A` start at 5 and 26 at -1.
    let past = |edge: &str| {
        format!(
            "a line's text or picture is drawn past the {edge} edge of its page, where no page \
             shows it"
        )
    };
    for (alignment, count, edges) in [
        (Alignment::Start, 31, vec![]),
        (Alignment::Start, 32, vec!["right"]),
        (Alignment::End, 25, vec![]),
        (Alignment::End, 26, vec!["left"]),
        (Alignment::Center, 100, vec!["left", "right"]),
    ] {
        let document = boxed(CompatMode::Word2013, 60.0, |style, _| {
            aligned(style, alignment, &"A".repeat(count)).with_wraps_text(false)
        });
        let (_, report) = draw(&document);
        let expected: Vec<String> = edges.into_iter().map(past).collect();
        assert_eq!(report, expected, "{alignment:?} {count}");
    }
}
