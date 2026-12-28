//! The check box of a legacy form (`FORMCHECKBOX`): the room it takes in its line, and the
//! lines it is drawn with.
//!
//! Word's reference of `E-form-fields.docx` shows boxes of four sizes, all in Calibri (#826).
//! In points, the outline measured along the middle of its lines:
//!
//! | Size | Room | Outline | Its top above the baseline | Its bottom below |
//! |---|---|---|---|---|
//! | 8 | 9.70 | 7.44 | 6.48 | 0.96 |
//! | 10 | 12.17 | 9.96 | 8.52 | 1.44 |
//! | 11 | 13.37 | 11.16 | 9.36 | 1.80 |
//! | 20 | 24.25 to 24.29 | 22.08 | 17.88 | 4.20 |
//!
//! The straight lines below come within 0.03 pt of the room and within 0.07 pt of the rest;
//! Word's PDF has its numbers on a grid of 0.12 pt. That boxes of other sizes and in other
//! fonts follow them too is a hypothesis until a Word render.

use officewright_core::{Color, Pt};

use crate::display::{LineItem, LineStyle, Point};

/// The room of a box in its line, in shares of its size.
const ROOM: f64 = 1.214;

/// How far the middle of the outline's left side is from where the box starts, in points:
/// the same at every size.
const INSET: f64 = 0.8;

/// The side of the outline: a share of the size, less a length in points.
const SIDE: (f64, f64) = (1.222, 2.3);

/// How high the middle of the outline is above the baseline: a share of the size, and a
/// length in points.
const MIDDLE: (f64, f64) = (0.339, 0.1);

/// How thick the outline's lines are, in points.
const OUTLINE_WIDTH: f64 = 0.72;

/// How thick the two lines across a box that is on are, in points.
const CROSS_WIDTH: f64 = 0.48;

/// A check box in a line, which counts as a character of its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CheckBox {
    /// Whether it is on.
    pub(crate) checked: bool,
    /// The size its field or the formatting of its run gives, which the line's height and the
    /// rise of the box go by, as `TextRun::formatted_size` of text.
    pub(crate) formatted: Pt,
    /// The size it is drawn at: smaller for a superscript or subscript.
    pub(crate) drawn: Pt,
}

impl CheckBox {
    /// The room it takes in its line at the normal width of characters.
    pub(crate) fn room(self) -> Pt {
        Pt(self.drawn.0 * ROOM)
    }

    /// The side of its outline: as small as its lines are thick in a box that has no room for
    /// more.
    fn side(self) -> f64 {
        (self.drawn.0 * SIDE.0 - SIDE.1).max(OUTLINE_WIDTH)
    }

    /// How far above the baseline it is drawn on the middle of its outline is.
    fn middle(self) -> f64 {
        self.drawn.0 * MIDDLE.0 + MIDDLE.1
    }

    /// How far its lines reach above the baseline it is drawn on.
    pub(crate) fn top(self) -> f64 {
        self.middle() + (self.side() + OUTLINE_WIDTH) / 2.0
    }

    /// Its lines in `color`, the box starting at `at`, on the baseline it is drawn on, with
    /// characters `scale` times their normal width: the outline, and for a box that is on the
    /// two lines from corner to corner.
    pub(crate) fn lines(self, at: Point, scale: f64, color: Color) -> Vec<LineItem> {
        let line = |from: (f64, f64), to: (f64, f64), width: f64| LineItem {
            from: Point {
                x: Pt(from.0),
                y: Pt(from.1),
            },
            to: Point {
                x: Pt(to.0),
                y: Pt(to.1),
            },
            width: Pt(width),
            style: LineStyle::Solid,
            color,
            of_text: true,
        };
        let left = at.x.0 + INSET * scale;
        let right = left + self.side() * scale;
        let top = at.y.0 - self.middle() - self.side() / 2.0;
        let bottom = top + self.side();
        // The sides across reach over the ends of those down, so that the corners are closed.
        let reach = OUTLINE_WIDTH / 2.0;
        let mut lines = vec![
            line((left - reach, top), (right + reach, top), OUTLINE_WIDTH),
            line(
                (left - reach, bottom),
                (right + reach, bottom),
                OUTLINE_WIDTH,
            ),
            line((left, top), (left, bottom), OUTLINE_WIDTH),
            line((right, top), (right, bottom), OUTLINE_WIDTH),
        ];
        if self.checked {
            lines.push(line((left, top), (right, bottom), CROSS_WIDTH));
            lines.push(line((left, bottom), (right, top), CROSS_WIDTH));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::DisplayItem;
    use crate::fonts::Fonts;
    use crate::ir::{
        Alignment, Block, Cell, ColorValue, Document, HeaderFooterSet, Inline, InlineObject,
        LineSpacing, LinkTarget, Margins, Note, NoteKind, ObjectContent, PageSetup, Paragraph,
        ParagraphProps, Row, RunFonts, RunStyle, RunStyleId, Section, Shading, Size, Spacing,
        TabStop, Table, TableLayout, TableProps, TextBox, Underline, VerticalPosition,
    };
    use crate::shape::Shaper;
    use crate::testing::{book, minimal};
    use officewright_core::PageSize;

    /// Text of the test font at 10 pt: its `A` is 6 pt wide, its space 2.5, and its lines
    /// reach 9 pt above the baseline and 2.5 below.
    fn plain() -> RunStyle {
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
    }

    /// Pages `width` by 200 pt with margins of 20.
    fn setup(width: f64) -> PageSetup {
        PageSetup::new(PageSize::new(Pt(width), Pt(200.0))).with_margins(
            Margins::default()
                .with_top(Pt(20.0))
                .with_bottom(Pt(20.0))
                .with_left(Pt(20.0))
                .with_right(Pt(20.0))
                .with_header(Pt(5.0))
                .with_footer(Pt(5.0)),
        )
    }

    /// What the first page of `document` draws, and the messages of the report.
    fn page(document: &Document) -> (Vec<DisplayItem>, Vec<String>) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let pages = crate::pages::paginate(document, &mut fonts, &mut shaper, 1000)
            .expect("pages")
            .pages;
        let items = pages.first().map(|page| page.items.clone());
        let report = fonts.into_report();
        let messages = report.iter().map(|entry| entry.message().to_owned());
        (items.unwrap_or_default(), messages.collect())
    }

    /// A page 220 pt wide with one paragraph of what `make` gives for a run of [`plain`]
    /// changed by `look`, whose first line has its top at 20, and what it draws.
    fn painted(
        look: impl Fn(RunStyle) -> RunStyle,
        props: ParagraphProps,
        make: impl Fn(RunStyleId, RunStyleId) -> Vec<Inline>,
    ) -> Vec<DisplayItem> {
        let mut document = Document::default();
        let mark = document.add_run_style(plain());
        let style = document.add_run_style(look(plain()));
        let paragraph = Paragraph::new(mark)
            .with_props(props)
            .with_inlines(make(mark, style));
        document.add_section(Section::new(setup(220.0)).with_blocks([paragraph.into()]));
        page(&document).0
    }

    /// Whether `line` is an underline or a strikethrough: level, and not as thick as the
    /// outline of a box.
    fn of_text_alone(line: &LineItem) -> bool {
        line.from.y == line.to.y && line.width != Pt(OUTLINE_WIDTH)
    }

    /// A box as it is drawn: the middle of its outline's sides, whether it has a cross, and
    /// its colour.
    #[derive(Clone, Copy, Debug)]
    struct Drawn {
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
        checked: bool,
        color: Color,
    }

    /// The boxes among `items`, checked to be whole: four sides that close the corners, and in
    /// a box that is on the two lines from corner to corner.
    fn boxes(items: &[DisplayItem]) -> Vec<Drawn> {
        let lines: Vec<&LineItem> = items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Line(line) => Some(line),
                _ => None,
            })
            .filter(|line| !of_text_alone(line))
            .collect();
        let ends = |line: &LineItem| (line.from.x.0, line.from.y.0, line.to.x.0, line.to.y.0);
        let near = |a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)| {
            [a.0 - b.0, a.1 - b.1, a.2 - b.2, a.3 - b.3]
                .iter()
                .all(|by| by.abs() < 1e-9)
        };
        let mut boxes: Vec<Drawn> = Vec::new();
        let mut rest = lines.as_slice();
        while let [above, below, start, end, after @ ..] = rest {
            let (left, top, _, bottom) = ends(start);
            let right = end.from.x.0;
            assert!(near(ends(end), (right, top, right, bottom)), "{end:?}");
            assert!(near(ends(above), (left - 0.36, top, right + 0.36, top)));
            assert!(near(
                ends(below),
                (left - 0.36, bottom, right + 0.36, bottom)
            ));
            let sides = [above, below, start, end];
            assert!(sides.iter().all(|line| line.width == Pt(0.72)));
            let mut lines: Vec<&LineItem> = sides.iter().map(|line| **line).collect();
            rest = after;
            let mut checked = false;
            if let [down, up, after @ ..] = after {
                if down.width == Pt(0.48) {
                    assert!(near(ends(down), (left, top, right, bottom)), "{down:?}");
                    assert!(near(ends(up), (left, bottom, right, top)), "{up:?}");
                    assert_eq!(up.width, Pt(0.48));
                    lines.extend([*down, *up]);
                    checked = true;
                    rest = after;
                }
            }
            let color = start.color;
            assert!(lines.iter().all(|line| line.color == color));
            assert!(lines.iter().all(|line| line.style == LineStyle::Solid));
            boxes.push(Drawn {
                left,
                top,
                right,
                bottom,
                checked,
                color,
            });
        }
        assert!(rest.is_empty(), "{rest:?}");
        boxes
    }

    /// Where the glyph runs of `items` start.
    fn text_starts(items: &[DisplayItem]) -> Vec<f64> {
        items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.x.0),
                _ => None,
            })
            .collect()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// Lines spaced `line`.
    fn spaced(line: LineSpacing) -> ParagraphProps {
        ParagraphProps::default().with_spacing(Spacing::default().with_line(line))
    }

    fn aligned(alignment: Alignment) -> ParagraphProps {
        ParagraphProps::default().with_alignment(alignment)
    }

    #[test]
    fn a_box_has_the_room_and_the_outline_word_gives_it_at_four_sizes() {
        // Word's reference of E-form-fields, in Calibri (#826).
        let word = [
            (8.0, 9.70, 7.44, 6.48, 0.96),
            (10.0, 12.17, 9.96, 8.52, 1.44),
            (11.0, 13.37, 11.16, 9.36, 1.80),
            (20.0, 24.27, 22.08, 17.88, 4.20),
        ];
        for (size, room, side, above, below) in word {
            let items = painted(
                |style| style,
                ParagraphProps::default(),
                |mark, style| {
                    vec![
                        Inline::check_box(false, Some(Pt(size)), style),
                        Inline::text("A", mark),
                    ]
                },
            );
            let drawn = boxes(&items);
            let [drawn] = drawn.as_slice() else {
                panic!("{size}: {drawn:?}");
            };
            // The line starts at 20; its baseline is 9 pt below its top, or as far as text of
            // the box's size has it.
            let baseline = 20.0 + 0.9 * size.max(10.0);
            let after = text_starts(&items);
            let [after] = after.as_slice() else {
                panic!("{size}: {after:?}");
            };
            assert!((after - 20.0 - room).abs() <= 0.03, "{size}: {after}");
            for (ours, word) in [
                (drawn.left - 20.0, 0.8),
                (drawn.right - drawn.left, side),
                (drawn.bottom - drawn.top, side),
                (baseline - drawn.top, above),
                (drawn.bottom - baseline, below),
            ] {
                assert!((ours - word).abs() <= 0.0701, "{size}: {ours}, Word {word}");
            }
        }
    }

    #[test]
    fn a_box_that_is_on_has_a_cross_and_one_without_a_size_is_as_large_as_its_text() {
        let items = painted(
            |style| style.with_size(Pt(20.0)),
            ParagraphProps::default(),
            |mark, style| {
                vec![
                    Inline::check_box(true, None, style),
                    Inline::check_box(false, Some(Pt(20.0)), mark),
                ]
            },
        );
        let drawn = boxes(&items);
        let [on, off] = drawn.as_slice() else {
            panic!("{drawn:?}");
        };
        assert!(on.checked && !off.checked);
        assert_eq!((on.top, on.bottom), (off.top, off.bottom));
        // Side by side: each takes its room.
        assert!(near(off.left - on.left, 24.28), "{drawn:?}");
        assert_eq!(on.color, Color::BLACK);
        // Complex-script and right-to-left text has a size of its own.
        for complex in [
            |style: RunStyle| style.with_complex_script(true),
            |style: RunStyle| style.with_rtl(true),
        ] {
            let items = painted(
                |style| complex(style).with_size_complex_script(Pt(20.0)),
                ParagraphProps::default(),
                |_, style| vec![Inline::check_box(false, None, style)],
            );
            let drawn = boxes(&items);
            let [complex] = drawn.as_slice() else {
                panic!("{drawn:?}");
            };
            assert!(near(complex.right - complex.left, off.right - off.left));
        }
    }

    #[test]
    fn a_box_of_a_size_too_small_for_its_outline_is_still_drawn() {
        for size in [0.0, 1.0, 2.0] {
            let items = painted(
                |style| style,
                ParagraphProps::default(),
                |_, style| vec![Inline::check_box(true, Some(Pt(size)), style)],
            );
            let drawn = boxes(&items);
            let [drawn] = drawn.as_slice() else {
                panic!("{size}: {drawn:?}");
            };
            assert!(near(drawn.right - drawn.left, 0.72), "{size}: {drawn:?}");
            assert!(near(drawn.bottom - drawn.top, 0.72), "{size}: {drawn:?}");
        }
    }

    #[test]
    fn a_line_is_as_high_as_text_of_its_box_s_size() {
        // The top of the next line, and the line's baseline from the outline's bottom.
        let measure = |line: LineSpacing, inlines: &dyn Fn(RunStyleId) -> Vec<Inline>| {
            let mut document = Document::default();
            let style = document.add_run_style(plain());
            let first = Paragraph::new(style)
                .with_props(spaced(line))
                .with_inlines(inlines(style));
            let next = Paragraph::new(style).with_inlines([Inline::text("A", style)]);
            let section = Section::new(setup(220.0)).with_blocks([first.into(), next.into()]);
            document.add_section(section);
            let (items, _) = page(&document);
            let baselines: Vec<f64> = items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Glyphs(run) => Some(run.origin.y.0),
                    _ => None,
                })
                .collect();
            let last = baselines.last().copied().expect("the next line's text");
            (last - 9.0 - 20.0, boxes(&items))
        };
        let single = LineSpacing::Multiple(1.0);
        let boxed = |size: Option<f64>, with_text: bool| {
            move |style: RunStyleId| {
                let mut inlines = vec![Inline::check_box(false, size.map(Pt), style)];
                if with_text {
                    inlines.push(Inline::text("A", style));
                }
                inlines
            }
        };
        // A superscript box leaves the line the height of its formatted size, as text does.
        let superscript = |style: RunStyle| style.with_vertical(VerticalPosition::Superscript);
        let height = |look: &dyn Fn(RunStyle) -> RunStyle| {
            let mut document = Document::default();
            let mark = document.add_run_style(plain());
            let style = document.add_run_style(look(plain()));
            let inlines = [
                Inline::check_box(false, Some(Pt(20.0)), style),
                Inline::line_break(Default::default(), mark),
                Inline::text("A", mark),
            ];
            let paragraph = Paragraph::new(mark).with_inlines(inlines);
            document.add_section(Section::new(setup(220.0)).with_blocks([paragraph.into()]));
            let (items, _) = page(&document);
            items.iter().find_map(|item| match item {
                DisplayItem::Glyphs(run) => Some(run.origin.y.0 - 9.0 - 20.0),
                _ => None,
            })
        };
        assert_eq!(height(&|style| style), Some(23.0));
        assert_eq!(height(&superscript), Some(23.0));
        // The bottom of a box of 20 pt is 4.19 pt below its baseline: 22.14 / 2 - 6.88.
        let below = 4.19;
        for with_text in [false, true] {
            // As high as text of 10 pt, of 20 pt, and with text beside it no lower than that.
            let height = |size| measure(single, &boxed(size, with_text)).0;
            assert!(near(height(None), 11.5));
            assert!(near(height(Some(20.0)), 23.0));
            let small = if with_text { 11.5 } else { 5.75 };
            assert!(near(height(Some(5.0)), small), "{with_text}");
            for (line, height, baseline) in [
                (LineSpacing::Multiple(1.0), 23.0, 18.0),
                (LineSpacing::Multiple(2.0), 46.0, 18.0),
                (LineSpacing::Multiple(0.5), 11.5, 9.0),
                (LineSpacing::AtLeast(Pt(40.0)), 40.0, 35.0),
                (LineSpacing::AtLeast(Pt(12.0)), 23.0, 18.0),
                // The box is drawn whole, over the line above.
                (LineSpacing::Exact(Pt(12.0)), 12.0, 9.6),
            ] {
                let (ours, drawn) = measure(line, &boxed(Some(20.0), with_text));
                assert!(near(ours, height), "{line:?}: {ours}");
                let [drawn] = drawn.as_slice() else {
                    panic!("{line:?}: {drawn:?}");
                };
                let bottom = 20.0 + baseline + below;
                assert!((drawn.bottom - bottom).abs() < 0.02, "{line:?}: {drawn:?}");
                assert!(near(drawn.bottom - drawn.top, 22.14), "{line:?}: {drawn:?}");
            }
        }
    }

    #[test]
    fn a_line_ends_beside_a_box_as_beside_a_letter() {
        // Where each box and each text starts, as (x, line): columns 60 pt wide, boxes of
        // 12.14 pt at 10 pt.
        let place = |make: &dyn Fn(RunStyleId) -> Vec<Inline>| {
            let mut document = Document::default();
            let style = document.add_run_style(plain());
            let paragraph = Paragraph::new(style).with_inlines(make(style));
            document.add_section(Section::new(setup(100.0)).with_blocks([paragraph.into()]));
            let (items, messages) = page(&document);
            assert!(messages.is_empty(), "{messages:?}");
            let line = |y: f64| ((y - 20.0) / 11.5).floor() as usize;
            boxes(&items)
                .iter()
                .map(|drawn| {
                    let x = drawn.left - INSET - 20.0;
                    ((x * 100.0).round() / 100.0, line(drawn.bottom - 3.0))
                })
                .collect::<Vec<_>>()
        };
        let check = |style| Inline::check_box(false, None, style);
        // 48 pt of text and a space: the box starts the next line.
        let after_space = |style| vec![Inline::text("AAAAAAAA ", style), check(style)];
        assert_eq!(place(&after_space), [(0.0, 1)]);
        // A box that a word follows without a space goes to the next line with it: 24 pt, a
        // space, the box and 24 pt more are 62.64.
        let before_word = |style| {
            vec![
                Inline::text("AAAA ", style),
                check(style),
                Inline::text("AAAA", style),
            ]
        };
        assert_eq!(place(&before_word), [(0.0, 1)]);
        // With a space after the box, the word goes alone.
        let before_space = |style| {
            vec![
                Inline::text("AAAA ", style),
                check(style),
                Inline::text(" AAAA", style),
            ]
        };
        assert_eq!(place(&before_space), [(26.5, 0)]);
        // Boxes side by side are one word: of 26.5 + 3 x 12.14 pt none stays, and one of six,
        // too long for a line, is cut between two boxes.
        let three = |style| {
            let text = Inline::text("AAAA ", style);
            std::iter::once(text)
                .chain((0..3).map(|_| check(style)))
                .collect()
        };
        assert_eq!(place(&three), [(0.0, 1), (12.14, 1), (24.28, 1)]);
        let six = |style| (0..6).map(|_| check(style)).collect();
        let lines: Vec<usize> = place(&six).iter().map(|&(_, line)| line).collect();
        assert_eq!(lines, [0, 0, 0, 0, 1, 1]);
    }

    #[test]
    fn a_box_moves_with_its_line_s_alignment_and_tabs() {
        // The column is 180 pt wide from 20; "A" is 6 pt and the box 12.14.
        let left = |props: ParagraphProps, make: &dyn Fn(RunStyleId) -> Vec<Inline>| {
            let items = painted(|style| style, props, |mark, _| make(mark));
            let drawn = boxes(&items);
            let [drawn] = drawn.as_slice() else {
                panic!("{drawn:?}");
            };
            drawn.left - INSET - 20.0
        };
        // At the end of the line: the box is content, so the space before it does not hang.
        let last = |style| {
            vec![
                Inline::text("A ", style),
                Inline::check_box(true, None, style),
            ]
        };
        let line = 6.0 + 2.5 + 12.14;
        assert!(near(left(ParagraphProps::default(), &last), 8.5));
        let centred = left(aligned(Alignment::Center), &last);
        assert!(near(centred, (180.0 - line) / 2.0 + 8.5), "{centred}");
        let end = left(aligned(Alignment::End), &last);
        assert!(near(end, 180.0 - 12.14), "{end}");
        // A justified line that ends in a line break takes the room between "A" and the box.
        let justified = left(aligned(Alignment::Both), &|style| {
            let mut inlines = last(style);
            inlines.push(Inline::line_break(Default::default(), style));
            inlines.push(Inline::text("A", style));
            inlines
        });
        assert!(near(justified, 180.0 - 12.14), "{justified}");
        // Right after a tab.
        let tabbed = left(
            ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(50.0))]),
            &|style| {
                vec![
                    Inline::text("A", style),
                    Inline::tab(style),
                    Inline::check_box(false, None, style),
                ]
            },
        );
        assert!(near(tabbed, 50.0), "{tabbed}");
    }

    #[test]
    fn a_box_is_drawn_as_a_character_of_its_run_would_be() {
        let red = Color::rgb(255, 0, 0);
        let make = |mark, style| {
            vec![
                Inline::check_box(true, None, style),
                Inline::text("A", mark),
            ]
        };
        let paint = |look: &dyn Fn(RunStyle) -> RunStyle| {
            let items = painted(look, ParagraphProps::default(), make);
            let drawn = boxes(&items);
            let [drawn] = drawn.as_slice() else {
                panic!("{drawn:?}");
            };
            (*drawn, text_starts(&items), items)
        };
        let (normal, starts, _) = paint(&|style| style);
        assert_eq!(starts, [32.14]);
        // In the colour of the text, which is white in the automatic colour on dark shading.
        let (coloured, ..) = paint(&|style| style.with_color(ColorValue::Rgb(red)));
        assert_eq!(coloured.color, red);
        let dark = Color::rgb(0, 0, 96);
        let (shaded, _, items) = paint(&|style| {
            style.with_shading(Some(Shading::default().with_fill(ColorValue::Rgb(dark))))
        });
        assert_eq!(shaded.color, Color::WHITE);
        // The shading is behind the box, over its room.
        let behind = items.iter().find_map(|item| match item {
            DisplayItem::Rect {
                at, width, color, ..
            } => Some((at.x, *width, *color)),
            _ => None,
        });
        let (x, width, color) = behind.expect("a shaded box");
        assert_eq!((x, color), (Pt(20.0), dark));
        assert!(near(width.0, 12.14), "{width:?}");
        assert!(matches!(items.first(), Some(DisplayItem::Rect { .. })));
        // Raised by its position, which raises the top of its line by as much.
        let (raised, ..) = paint(&|style| style.with_position(Pt(3.0)));
        assert!(near(raised.top, normal.top) && near(raised.bottom, normal.bottom));
        let (lowered, ..) = paint(&|style| style.with_position(Pt(-3.0)));
        assert!(near(lowered.top, normal.top + 3.0), "{lowered:?}");
        // As a superscript, at the size and height of one.
        let (superscript, starts, _) =
            paint(&|style| style.with_vertical(VerticalPosition::Superscript));
        let half = (superscript.right - superscript.left) / 2.0;
        assert!(near(starts[0] - 20.0, 6.0 * 1.214), "{starts:?}");
        assert!(near(half, (6.0 * 1.222 - 2.3) / 2.0), "{superscript:?}");
        assert!(superscript.bottom < normal.bottom - 2.0, "{superscript:?}");
        // Twice as wide in characters twice as wide, and with their spacing after it.
        let (wide, starts, _) = paint(&|style| style.with_scale(200).with_letter_spacing(Pt(1.5)));
        assert!(near(starts[0] - 20.0, 2.0 * 12.14 + 1.5), "{starts:?}");
        assert!(near(wide.left - 20.0, 2.0 * INSET), "{wide:?}");
        assert!(near(wide.right - wide.left, 2.0 * 9.92), "{wide:?}");
        assert!(near(wide.bottom - wide.top, 9.92), "{wide:?}");
        // Spacing that leaves it no width leaves it drawn, and the line where it is.
        let (condensed, starts, _) = paint(&|style| style.with_letter_spacing(Pt(-50.0)));
        assert_eq!(starts, [20.0]);
        assert!(near(condensed.left, normal.left), "{condensed:?}");
    }

    #[test]
    fn a_box_condensed_to_no_width_is_content_of_its_line() {
        // The space before it does not hang past the end of a centred line.
        let items = painted(
            |style| style.with_letter_spacing(Pt(-50.0)),
            aligned(Alignment::Center),
            |mark, style| {
                vec![
                    Inline::text("A ", mark),
                    Inline::check_box(false, None, style),
                ]
            },
        );
        let starts = text_starts(&items);
        assert_eq!(starts.first(), Some(&(20.0 + (180.0 - 8.5) / 2.0)));
    }

    #[test]
    fn a_box_is_underlined_and_struck_out_with_its_run() {
        let lines = |look: &dyn Fn(RunStyle) -> RunStyle| {
            let items = painted(look, ParagraphProps::default(), |_, style| {
                vec![
                    Inline::text("A", style),
                    Inline::check_box(false, None, style),
                ]
            });
            items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) if of_text_alone(line) => {
                        Some((line.from.x.0, line.to.x.0, line.from.y.0))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for look in [
            (|style: RunStyle| style.with_underline(Some(Underline::default())))
                as fn(RunStyle) -> RunStyle,
            |style| style.with_strike(true),
        ] {
            let drawn = lines(&look);
            let [text, check_box] = drawn.as_slice() else {
                panic!("{drawn:?}");
            };
            // One line goes on under or through both.
            assert_eq!((text.0, text.1), (20.0, 26.0));
            assert!(near(check_box.0, 26.0) && near(check_box.1, 38.14));
            assert_eq!(text.2, check_box.2);
        }
        assert!(lines(&|style| style).is_empty());
    }

    #[test]
    fn a_superscript_and_a_box_underlined_together_have_one_line_under_both() {
        // The one on the baseline puts the line of the stretch under it.
        let underlined = plain().with_underline(Some(Underline::default()));
        let raised = underlined
            .clone()
            .with_vertical(VerticalPosition::Superscript);
        let heights = |styles: [&RunStyle; 2]| {
            let mut document = Document::default();
            let [check_box, text] = styles.map(|style| document.add_run_style(style.clone()));
            let paragraph = Paragraph::new(text).with_inlines([
                Inline::check_box(false, None, check_box),
                Inline::text("A", text),
            ]);
            document.add_section(Section::new(setup(220.0)).with_blocks([paragraph.into()]));
            let (items, _) = page(&document);
            let heights = items.iter().filter_map(|item| match item {
                DisplayItem::Line(line) if of_text_alone(line) => Some(line.from.y.0),
                _ => None,
            });
            heights.collect::<Vec<f64>>()
        };
        let level = heights([&underlined, &underlined]);
        assert_eq!(level.len(), 2);
        assert_eq!(heights([&underlined, &raised]), level);
        assert_eq!(heights([&raised, &underlined]), level);
        // Two raised ones have it nearer.
        let both = heights([&raised, &raised]);
        assert!(both.iter().zip(&level).all(|(both, level)| both < level));
    }

    #[test]
    fn a_box_in_a_hidden_run_is_not_drawn_and_takes_no_room() {
        let items = painted(
            |style| style.with_hidden(true),
            ParagraphProps::default(),
            |mark, style| {
                vec![
                    Inline::check_box(true, Some(Pt(40.0)), style),
                    Inline::text("A", mark),
                ]
            },
        );
        assert!(boxes(&items).is_empty());
        assert_eq!(text_starts(&items), [20.0]);
    }

    #[test]
    fn a_link_covers_the_box_in_it() {
        let items = painted(
            |style| style,
            ParagraphProps::default(),
            |mark, style| {
                vec![
                    Inline::text("A", mark),
                    Inline::link_start(LinkTarget::Uri("https://example.org/".to_owned())),
                    Inline::check_box(false, None, style),
                    Inline::link_end(),
                    Inline::text("A", mark),
                ]
            },
        );
        let links: Vec<(f64, f64)> = items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Link { at, width, .. } => Some((at.x.0, width.0)),
                _ => None,
            })
            .collect();
        let [(x, width)] = links.as_slice() else {
            panic!("{links:?}");
        };
        assert!(near(*x, 26.0) && near(*width, 12.14), "{links:?}");
    }

    #[test]
    fn boxes_are_drawn_in_cells_headers_text_boxes_and_footnotes() {
        let mut document = Document::default();
        let style = document.add_run_style(plain());
        let sized = |size: f64| -> Block {
            Paragraph::new(style)
                .with_inlines([Inline::check_box(false, Some(Pt(size)), style)])
                .into()
        };
        let note = document.add_note(Note::new(NoteKind::Footnote, [sized(8.0)]));
        let cell = Cell::default().with_blocks([sized(9.0)]);
        let table = Table::default()
            .with_props(TableProps::default().with_layout(TableLayout::Fixed))
            .with_grid([Pt(50.0)])
            .with_rows([Row::default().with_cells([cell])]);
        let frame = InlineObject::new(
            ObjectContent::text_box(TextBox::new().with_blocks([sized(10.0)])),
            Size::new(Pt(60.0), Pt(30.0)),
        );
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::Object(frame),
            Inline::note_reference(note, true, style),
        ]);
        document.add_section(
            Section::new(setup(220.0))
                .with_headers(HeaderFooterSet::default().with_primary([sized(7.0)]))
                .with_blocks([table.into(), paragraph.into()]),
        );
        document.validate().expect("a valid document");
        let (items, messages) = page(&document);
        assert!(messages.is_empty(), "{messages:?}");
        let mut sizes: Vec<f64> = boxes(&items)
            .iter()
            .map(|drawn| ((drawn.right - drawn.left + SIDE.1) / SIDE.0).round())
            .collect();
        sizes.sort_by(f64::total_cmp);
        assert_eq!(sizes, [7.0, 8.0, 9.0, 10.0]);
    }

    #[test]
    fn a_box_past_the_edge_of_its_page_is_reported() {
        // In lines of exactly 20 pt, whose baseline is 16 below the top at 20, the box of a
        // size reaches as far up as its lines, and nothing else is on the line.
        let message = |edge: &str| {
            format!(
                "a line's text or picture is drawn past the {edge} edge of its page, where no \
                 page shows it"
            )
        };
        let report = |size: f64, in_table: bool, style: &dyn Fn(RunStyle) -> RunStyle| {
            let mut document = Document::default();
            let id = document.add_run_style(style(plain()));
            let paragraph: Block = Paragraph::new(id)
                .with_props(spaced(LineSpacing::Exact(Pt(20.0))))
                .with_inlines([Inline::check_box(false, Some(Pt(size)), id)])
                .into();
            let block = if in_table {
                let cell = Cell::default().with_blocks([paragraph]);
                Table::default()
                    .with_props(TableProps::default().with_layout(TableLayout::Fixed))
                    .with_grid([Pt(170.0)])
                    .with_rows([Row::default().with_cells([cell])])
                    .into()
            } else {
                paragraph
            };
            document.add_section(Section::new(setup(220.0)).with_blocks([block]));
            let (_, messages) = page(&document);
            messages
                .into_iter()
                .filter(|message| message.contains("edge of its page"))
                .collect::<Vec<_>>()
        };
        for in_table in [false, true] {
            // The baseline is 36 pt below the page's top edge. The outline of a box of 38 pt
            // reaches 35.4 pt above it, whatever empty room its font has above that; one of
            // 39 pt 36.3 pt.
            let level = |style: RunStyle| style;
            assert!(report(38.0, in_table, &level).is_empty(), "{in_table}");
            assert_eq!(report(39.0, in_table, &level), [message("top")]);
            // Raised by 3 pt, one of 36 pt does.
            let raised = |style: RunStyle| style.with_position(Pt(3.0));
            assert!(report(36.0, in_table, &level).is_empty(), "{in_table}");
            assert_eq!(report(36.0, in_table, &raised), [message("top")]);
        }
        // Lowered, it reaches as far down as text of its size, 2.5 pt below 10 pt text: from
        // the baseline at 36 on a page 200 pt high.
        let lowered = |by: f64| move |style: RunStyle| style.with_position(Pt(-by));
        assert!(report(10.0, false, &lowered(161.0)).is_empty());
        assert_eq!(report(10.0, false, &lowered(162.0)), [message("bottom")]);
    }

    #[test]
    fn a_lowered_box_reaches_as_far_down_beside_text() {
        // On a page 200 pt high, text on the baseline at 36 and a box that is lowered from it.
        let report = |by: f64| {
            let mut document = Document::default();
            let mark = document.add_run_style(plain());
            let lowered = document.add_run_style(plain().with_position(Pt(-by)));
            let paragraph = Paragraph::new(mark)
                .with_props(spaced(LineSpacing::Exact(Pt(20.0))))
                .with_inlines([
                    Inline::text("A", mark),
                    Inline::check_box(false, None, lowered),
                    Inline::text("A", mark),
                ]);
            document.add_section(Section::new(setup(220.0)).with_blocks([paragraph.into()]));
            page(&document).1
        };
        // The text ends 2.5 pt below the baseline, and the box as far below its own.
        assert_eq!(report(161.0), Vec::<String>::new());
        let [message] = &report(162.0)[..] else {
            panic!("one entry");
        };
        assert!(
            message.contains("past the bottom edge of its page"),
            "{message}"
        );
    }

    #[test]
    fn the_report_names_a_box_wider_than_its_line() {
        let report = |make: &dyn Fn(RunStyleId) -> Inline| {
            let mut document = Document::default();
            let style = document.add_run_style(plain());
            let paragraph = Paragraph::new(style).with_inlines([make(style)]);
            document.add_section(Section::new(setup(45.0)).with_blocks([paragraph.into()]));
            page(&document).1
        };
        // The column is 5 pt wide; a box is 12.14 pt and "A" 6 pt.
        let wider = |what| format!("{what} is wider than its line and reaches past its end");
        let check_box = report(&|style| Inline::check_box(false, None, style));
        assert_eq!(check_box, [wider("a check box")]);
        let text = report(&|style| Inline::text("A", style));
        assert_eq!(text, [wider("a character")]);
    }

    #[test]
    fn a_paragraph_of_thousands_of_boxes_is_laid_out() {
        let items = painted(
            |style| style,
            ParagraphProps::default(),
            |_, style| {
                (0..20_000)
                    .flat_map(|_| {
                        [
                            Inline::check_box(true, None, style),
                            Inline::text(" ", style),
                        ]
                    })
                    .collect()
            },
        );
        // Twelve on each of the page's 13 lines: 12 x 14.64 pt less the last space.
        assert_eq!(boxes(&items).len(), 12 * 13);
    }
}
