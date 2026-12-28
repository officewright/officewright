//! The shading of paragraphs and of the space between them (#823, #1083), wherever a page, a
//! column, a row or a header ends: pages 300 pt wide with margins of 20, of exact lines of
//! 20 pt of the test font at 10 pt, whose baseline is 16 pt below their top.
//!
//! Shading only adds fills. So each document is laid out twice, with its shading and without:
//! everything else has to be drawn alike, and the fills have to be those of its paragraphs.

use std::ops::Range;

use officewright_core::{Color, PageSize, Pt};

use super::{MAX_FRAME_LAID, Page, paginate, paginate_with};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    Block, Border, BorderStyle, BreakClear, Cell, ColorValue, Columns, CompatMode, Document,
    DocumentSettings, HeaderFooterSet, Indent, Inline, InlineObject, LineSpacing, Margins, Note,
    NoteKind, NoteSeparators, ObjectContent, PageSetup, Paragraph, ParagraphBorders,
    ParagraphProps, Row, RunFonts, RunStyle, RunStyleId, Section, Shading, Size, Spacing, Table,
    TableLayout, TableProps, TextBox,
};
use crate::shape::Shaper;
use crate::tables::MAX_TABLE_REDRAWN;
use crate::testing::{book, minimal};

/// How far the fill behind lines reaches past them through the space of 1 pt of a border, as
/// that is drawn.
const BORDER_SPACE: f64 = 0.96;

/// A paragraph of a document of this module.
#[derive(Clone, Debug, Default)]
struct Shaded {
    /// Its number in the document, which its text starts with.
    number: usize,
    /// The number of the paragraph right above it in its story, if one is.
    above: Option<usize>,
    lines: usize,
    before: f64,
    after: f64,
    fill: Option<Color>,
    borders: Option<BorderStyle>,
    /// Indented, so that it shares no box with one that is not.
    indented: bool,
    keep_next: bool,
    keep_lines: bool,
    widow_control: bool,
    /// The paragraphs of its footnote.
    note: Vec<Shaded>,
}

/// What the body of a document holds: a paragraph, or a table of one row, by its cells.
#[derive(Clone, Debug)]
enum Part {
    Paragraph(Shaded),
    Row(Vec<Vec<Shaded>>),
}

/// A document of shaded paragraphs, numbered from 0 as [`Case::paragraphs`] gives them.
#[derive(Clone, Debug)]
struct Case {
    mode: CompatMode,
    /// How tall its pages are.
    height: f64,
    columns: u16,
    header: Vec<Shaded>,
    body: Vec<Part>,
}

impl Case {
    /// Its paragraphs, those of the header first, each before those of its footnote, and
    /// whether it is in the header.
    fn paragraphs(&self) -> Vec<(&Shaded, bool)> {
        let mut all: Vec<(&Shaded, bool)> = self.header.iter().map(|it| (it, true)).collect();
        for part in &self.body {
            match part {
                Part::Paragraph(it) => {
                    all.push((it, false));
                    all.extend(it.note.iter().map(|it| (it, false)));
                }
                Part::Row(cells) => all.extend(cells.iter().flatten().map(|it| (it, false))),
            }
        }
        all
    }

    /// The document, its paragraphs shaded or not.
    fn document(&self, shaded: bool) -> Document {
        let mut document = Document::new(DocumentSettings::default().with_compat_mode(self.mode));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let exact = |inline: Inline| -> Block {
            Paragraph::new(style)
                .with_props(spacing(0.0, 0.0))
                .with_inlines([inline])
                .into()
        };
        document.set_note_separators(
            NoteKind::Footnote,
            NoteSeparators::default()
                .with_separator([exact(Inline::separator(style))])
                .with_continuation_separator([exact(Inline::continuation_separator(style))]),
        );
        let blocks = |all: &[Shaded]| -> Vec<Block> {
            all.iter().map(|it| it.block(style, None, shaded)).collect()
        };
        let mut body: Vec<Block> = Vec::new();
        for part in &self.body {
            body.push(match part {
                Part::Paragraph(it) => {
                    let note = (!it.note.is_empty())
                        .then(|| document.add_note(Note::new(NoteKind::Footnote, blocks(&it.note))))
                        .map(|note| Inline::note_reference(note, false, style));
                    it.block(style, note, shaded)
                }
                Part::Row(cells) => {
                    let row: Vec<Cell> = cells
                        .iter()
                        .map(|it| Cell::default().with_blocks(blocks(it)))
                        .collect();
                    // Two cells are no wider than one of two columns.
                    Table::default()
                        .with_grid(vec![Pt(50.0); row.len()])
                        .with_props(TableProps::default().with_layout(TableLayout::Fixed))
                        .with_rows([Row::default().with_cells(row)])
                        .into()
                }
            });
        }
        let size = PageSize::new(Pt(300.0), Pt(self.height));
        let margins = Margins::default()
            .with_top(Pt(20.0))
            .with_bottom(Pt(20.0))
            .with_left(Pt(20.0))
            .with_right(Pt(20.0))
            .with_header(Pt(10.0));
        let mut section =
            Section::new(PageSetup::new(size).with_margins(margins)).with_blocks(body);
        if self.columns > 1 {
            let columns = Columns::default().with_count(self.columns);
            section = section.with_columns(columns.with_spacing(Pt(20.0)));
        }
        if !self.header.is_empty() {
            let headers = HeaderFooterSet::default().with_primary(blocks(&self.header));
            section = section.with_headers(headers);
        }
        document.add_section(section);
        document
    }
}

fn spacing(before: f64, after: f64) -> ParagraphProps {
    ParagraphProps::default().with_spacing(
        Spacing::default()
            .with_line(LineSpacing::Exact(Pt(20.0)))
            .with_before(Pt(before))
            .with_after(Pt(after)),
    )
}

impl Shaded {
    fn block(&self, style: RunStyleId, note: Option<Inline>, shaded: bool) -> Block {
        let mut inlines = Vec::new();
        for line in 0..self.lines {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, style));
            }
            inlines.push(Inline::text(format!("P{}L{line}.", self.number), style));
        }
        inlines.extend(note);
        let border = self.borders.map(|style| {
            Border::default()
                .with_style(style)
                .with_width(Pt(0.5))
                .with_space(Pt(1.0))
                .with_color(ColorValue::Rgb(Color::rgb(255, 0, 0)))
        });
        let borders = ParagraphBorders::default()
            .with_top(border)
            .with_bottom(border)
            .with_start(border)
            .with_end(border)
            .with_between(border);
        let fill = self.fill.filter(|_| shaded);
        let indent = Indent::default().with_start(Pt(if self.indented { 6.0 } else { 0.0 }));
        let props = spacing(self.before, self.after)
            .with_borders(borders)
            .with_indent(indent)
            .with_keep_next(self.keep_next)
            .with_keep_lines(self.keep_lines)
            .with_widow_control(self.widow_control)
            .with_shading(fill.map(|fill| Shading::default().with_fill(ColorValue::Rgb(fill))));
        Paragraph::new(style)
            .with_props(props)
            .with_inlines(inlines)
            .into()
    }

    /// The height and the colour of the fill of the space between it and `upper`, right above
    /// it: where both are shaded and share one box, in the colour of the one whose space is
    /// the larger, the upper one's where they are equal.
    fn fill_above(&self, upper: &Self) -> Option<(f64, Color)> {
        let height = self.before.max(upper.after);
        let one_box = upper.borders == self.borders && upper.indented == self.indented;
        let (own, under) = (self.fill?, upper.fill?);
        let color = if self.before > upper.after {
            own
        } else {
            under
        };
        (one_box && height > 0.0).then_some((height, color))
    }
}

fn pages(document: &Document) -> Vec<Page> {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let laid = paginate(document, &mut fonts, &mut Shaper::new(), 200);
    laid.expect("pages").pages
}

/// Lines of a paragraph drawn one under the other.
#[derive(Debug)]
struct Drawn {
    number: usize,
    lines: Range<usize>,
    /// Where the first starts, and its top.
    x: f64,
    top: f64,
    /// The places of their items.
    items: Vec<usize>,
}

impl Drawn {
    fn bottom(&self) -> f64 {
        self.top + 20.0 * self.items.len() as f64
    }
}

/// The parts of paragraphs `page` draws, in the order drawn.
fn parts_of(page: &Page) -> Vec<Drawn> {
    let mut parts: Vec<Drawn> = Vec::new();
    for (place, item) in page.items.iter().enumerate() {
        let DisplayItem::Glyphs(run) = item else {
            continue;
        };
        let text: String = run.clusters.iter().map(|it| it.text.as_str()).collect();
        // The number of a note can follow the line in the same run.
        let line = text.strip_prefix('P').and_then(|it| it.split_once('.'));
        let Some((number, line)) = line.and_then(|(it, _)| it.split_once('L')) else {
            continue;
        };
        let (number, line): (usize, usize) = (number.parse().unwrap(), line.parse().unwrap());
        let (x, top) = (run.origin.x.0, run.origin.y.0 - 16.0);
        match parts.last_mut() {
            Some(part)
                if (part.number, part.lines.end) == (number, line)
                    && (part.x - x).abs() < 0.01
                    && (part.bottom() - top).abs() < 0.01 =>
            {
                part.lines.end += 1;
                part.items.push(place);
            }
            _ => parts.push(Drawn {
                number,
                lines: line..line + 1,
                x,
                top,
                items: vec![place],
            }),
        }
    }
    parts
}

/// A fill a page draws, and the place of its item.
#[derive(Clone, Copy, Debug)]
struct Fill {
    item: usize,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    color: Color,
}

/// What `page` draws beside fills, and its fills: the rectangles of a colour with all the green
/// there is, which no border and no text has.
fn fills_of(page: &Page) -> (Vec<&DisplayItem>, Vec<Fill>) {
    let (mut others, mut fills) = (Vec::new(), Vec::new());
    for (place, item) in page.items.iter().enumerate() {
        match item {
            DisplayItem::Rect {
                at,
                width,
                height,
                color,
            } if color.green() == 255 => fills.push(Fill {
                item: place,
                left: at.x.0,
                top: at.y.0,
                right: at.x.0 + width.0,
                bottom: at.y.0 + height.0,
                color: *color,
            }),
            _ => others.push(item),
        }
    }
    (others, fills)
}

/// What is wrong with the pages of `case`.
fn faults(case: &Case) -> Vec<String> {
    let (shaded, plain) = (pages(&case.document(true)), pages(&case.document(false)));
    let paragraphs = case.paragraphs();
    let mut faults = Vec::new();
    // Every line is on a page once, and those of the header on every page.
    let mut found: Vec<(usize, usize)> = Vec::new();
    for part in shaded.iter().flat_map(parts_of) {
        found.extend(part.lines.map(|line| (part.number, line)));
    }
    found.sort_unstable();
    let mut wanted = Vec::new();
    for (number, (paragraph, in_header)) in paragraphs.iter().enumerate() {
        assert_eq!(paragraph.number, number, "numbered in order");
        let times = if *in_header { plain.len() } else { 1 };
        for line in 0..paragraph.lines {
            wanted.extend(vec![(number, line); times]);
        }
    }
    if found != wanted {
        let lost: Vec<_> = wanted.iter().filter(|it| !found.contains(it)).collect();
        let (found, wanted) = (found.len(), wanted.len());
        faults.push(format!("{found} lines instead of {wanted}, lost {lost:?}"));
    }
    if shaded.len() != plain.len() {
        faults.push(format!("{} pages, not {}", shaded.len(), plain.len()));
    }
    for (index, (page, plain)) in shaded.iter().zip(&plain).enumerate() {
        let (others, fills) = fills_of(page);
        if others != plain.items.iter().collect::<Vec<_>>() {
            let (others, plain) = (others.len(), plain.items.len());
            faults.push(format!(
                "page {index}: not drawn as without shading ({others} items, {plain})"
            ));
        }
        let of_page = fill_faults(&paragraphs, &parts_of(page), &fills);
        faults.extend(of_page.iter().map(|fault| format!("page {index}: {fault}")));
    }
    faults
}

/// What is wrong with `fills`, those of a page that draws `parts`: each part of a shaded
/// paragraph has one behind its lines, the space between two such parts of one box has one
/// behind all that the upper one draws, and there is no other.
fn fill_faults(paragraphs: &[(&Shaded, bool)], parts: &[Drawn], fills: &[Fill]) -> Vec<String> {
    let mut faults = Vec::new();
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    // The fills behind a part, which reach past its lines by the space of a border at most.
    let behind = |part: &Drawn| -> Vec<Fill> {
        let own = |fill: &&Fill| {
            let (above, below) = (part.top - fill.top, fill.bottom - part.bottom());
            Some(fill.color) == paragraphs[part.number].0.fill
                && (fill.left..fill.right).contains(&part.x)
                && [above, below]
                    .iter()
                    .all(|past| near(*past, 0.0) || near(*past, BORDER_SPACE))
        };
        fills.iter().filter(own).copied().collect()
    };
    let mut wanted = 0;
    for part in parts {
        let (paragraph, number) = (paragraphs[part.number].0, part.number);
        for (item, line) in part.items.iter().zip(part.lines.clone()) {
            let middle = part.top + 20.0 * (line - part.lines.start) as f64 + 10.0;
            let over = |fill: &Fill| {
                fill.item > *item
                    && (fill.left..fill.right).contains(&part.x)
                    && (fill.top..fill.bottom).contains(&middle)
            };
            if fills.iter().any(over) {
                faults.push(format!("a fill over line {line} of paragraph {number}"));
            }
        }
        let own = behind(part);
        let shaded = usize::from(paragraph.fill.is_some());
        wanted += shaded;
        if own.len() != shaded {
            faults.push(format!("{} fills behind paragraph {number}", own.len()));
        }
        // The space between it and the end of the paragraph above, where that is over it.
        let Some(over) = paragraph.above.filter(|_| part.lines.start == 0) else {
            continue;
        };
        let upper = paragraphs[over].0;
        let Some((height, color)) = paragraph.fill_above(upper) else {
            continue;
        };
        let Some(above) = parts
            .iter()
            .find(|it| it.number == over && it.lines.end == upper.lines && near(it.x, part.x))
        else {
            continue;
        };
        wanted += 1;
        let (Some(own), Some(upper)) = (own.first(), behind(above).first().copied()) else {
            continue;
        };
        let between = fills.iter().filter(|fill| {
            fill.color == color
                && near(fill.bottom, own.top)
                && near(fill.bottom - fill.top, height)
                && (near(fill.left, own.left) && near(fill.right, own.right))
        });
        match between.collect::<Vec<_>>()[..] {
            [fill] if fill.item < upper.item => {}
            [_] => faults.push(format!(
                "the fill above paragraph {number} lies over the one before it"
            )),
            ref more => faults.push(format!("{} fills above paragraph {number}", more.len())),
        }
    }
    if fills.len() != wanted {
        faults.push(format!("{} fills instead of {wanted}", fills.len()));
    }
    faults
}

impl Case {
    /// A document with `body` in Word 2013's mode, on pages that hold eight lines.
    fn new(body: Vec<Part>) -> Self {
        Self {
            mode: CompatMode::Word2013,
            height: 200.0,
            columns: 1,
            header: Vec::new(),
            body,
        }
    }

    /// Itself with its paragraphs numbered, and each that is shaded in a light colour of its
    /// own, or all in the same where `alike`.
    fn numbered(mut self, alike: bool) -> Self {
        /// Numbers `paragraphs`, which go on below the one `above`, and leaves the last of
        /// them there; `notes` is the last of the notes so far.
        fn story<'a>(
            paragraphs: impl IntoIterator<Item = &'a mut Shaded>,
            next: &mut usize,
            alike: bool,
            (above, notes): (&mut Option<usize>, &mut Option<usize>),
        ) {
            for paragraph in paragraphs {
                let number = *next;
                (paragraph.number, paragraph.above) = (number, *above);
                *above = Some(number);
                *next += 1;
                let part = |of: usize| 200 + u8::try_from(of % 50).unwrap();
                let own = Color::rgb(part(number), 255, part(number / 50));
                let color = if alike {
                    Color::rgb(217, 255, 217)
                } else {
                    own
                };
                paragraph.fill = paragraph.fill.map(|_| color);
                // The footnotes of a page share one box, as the paragraphs of the text do.
                story(&mut paragraph.note, next, alike, (notes, &mut None));
            }
        }
        let (mut next, mut notes) = (0, None);
        let mut own = |paragraphs: &mut dyn Iterator<Item = &mut Shaded>| {
            story(paragraphs, &mut next, alike, (&mut None, &mut notes));
        };
        own(&mut self.header.iter_mut());
        let mut parts = self.body.iter_mut().peekable();
        while let Some(part) = parts.next() {
            match part {
                Part::Row(cells) => cells.iter_mut().for_each(|cell| own(&mut cell.iter_mut())),
                Part::Paragraph(first) => {
                    let mut flow = vec![first];
                    while let Some(Part::Paragraph(it)) =
                        parts.next_if(|part| matches!(part, Part::Paragraph(_)))
                    {
                        flow.push(it);
                    }
                    own(&mut flow.into_iter());
                }
            }
        }
        self
    }
}

/// Numbers that look random and are the same on every run (SplitMix64).
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^= mixed >> 31;
        usize::try_from(mixed % end as u64).unwrap()
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    /// Whether something happens that does in `percent` of a hundred cases.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    /// A paragraph of at most `lines` lines, where one is kept with the next in `kept` of a
    /// hundred.
    fn paragraph(&mut self, lines: usize, kept: usize, borders: Option<BorderStyle>) -> Shaded {
        Shaded {
            lines: 1 + self.below(lines),
            before: self.one_of(&[0.0, 3.0, 6.0, 6.0, 12.0]),
            after: self.one_of(&[0.0, 3.0, 6.0, 6.0, 12.0]),
            fill: (!self.chance(15)).then_some(Color::BLACK),
            borders: borders.filter(|_| !self.chance(8)),
            indented: self.chance(12),
            keep_next: self.chance(kept),
            keep_lines: self.chance(10),
            widow_control: self.chance(50),
            ..Shaded::default()
        }
    }

    /// A document: paragraphs, some in the two cells of a row, some with a footnote, on pages
    /// of one column or two, some under a header.
    fn case(&mut self) -> Case {
        let borders = self.one_of(&[
            None,
            None,
            Some(BorderStyle::Single),
            Some(BorderStyle::Double),
            Some(BorderStyle::Triple),
        ]);
        let kept = self.one_of(&[0, 40, 70, 85]);
        let mut body = Vec::new();
        for _ in 0..6 + self.below(12) {
            if self.chance(12) {
                let mut cell = || {
                    (0..=self.below(4))
                        .map(|_| self.paragraph(4, kept, borders))
                        .collect()
                };
                body.push(Part::Row(vec![cell(), cell()]));
            }
            let mut paragraph = self.paragraph(4, kept, borders);
            if self.chance(8) {
                paragraph.note = (0..=self.below(3))
                    .map(|_| self.paragraph(2, 0, borders))
                    .collect();
            }
            body.push(Part::Paragraph(paragraph));
        }
        let header = if self.chance(20) {
            1 + self.below(3)
        } else {
            0
        };
        let case = Case {
            mode: self.one_of(&[
                CompatMode::Word2007,
                CompatMode::Word2010,
                CompatMode::Word2013,
            ]),
            height: self.one_of(&[180.0, 200.0, 240.0, 300.0]),
            columns: if self.chance(30) { 2 } else { 1 },
            header: (0..header).map(|_| self.paragraph(1, 0, borders)).collect(),
            body,
        };
        let alike = self.chance(40);
        case.numbered(alike)
    }
}

#[test]
fn shading_adds_only_the_fills_of_its_paragraphs() {
    // The same documents on every run, each compared with itself without shading.
    let mut wrong = Vec::new();
    for seed in 0..DOCUMENTS {
        let case = Numbers(seed).case();
        let faults = faults(&case);
        if !faults.is_empty() {
            wrong.push((seed, faults, case));
        }
    }
    let count = wrong.len();
    if let Some((seed, faults, case)) = wrong.first() {
        panic!("{count} of {DOCUMENTS} documents, the first {seed}: {faults:#?}\n{case:?}");
    }
}

/// How many documents [`shading_adds_only_the_fills_of_its_paragraphs`] lays out.
const DOCUMENTS: u64 = 150;

/// A shaded paragraph of `lines` lines.
fn shaded(lines: usize, (before, after): (f64, f64), borders: Option<BorderStyle>) -> Shaded {
    Shaded {
        lines,
        before,
        after,
        fill: Some(Color::BLACK),
        borders,
        ..Shaded::default()
    }
}

/// The numbers of the paragraphs `page` draws, and how many fills.
fn drawn(page: &Page) -> (Vec<usize>, usize) {
    let numbers = parts_of(page).iter().map(|part| part.number).collect();
    (numbers, fills_of(page).1.len())
}

#[test]
fn a_shaded_paragraph_moved_to_the_next_page_takes_only_what_it_drew() {
    // #1083: two shaded paragraphs under lines without shading, and one or two kept with the
    // next, which fit below them; the last, whose two lines stay together, does not. So those
    // kept with it are taken off the page again, each with the fill of the space above it, and
    // the page keeps the text and the fill of the two, and the one between them.
    use BorderStyle::{Double, Single, Triple};
    for borders in [None, Some(Single), Some(Double), Some(Triple)] {
        for space in [(6.0, 0.0), (0.0, 6.0), (3.0, 6.0), (6.0, 3.0)] {
            for kept in [1, 2] {
                let plain = Shaded {
                    lines: 1,
                    ..Shaded::default()
                };
                let one = shaded(1, space, borders);
                let chained = Shaded {
                    keep_next: true,
                    ..one.clone()
                };
                let last = Shaded {
                    lines: 2,
                    widow_control: true,
                    ..one.clone()
                };
                let mut body = vec![plain; 4 - kept];
                body.extend([one.clone(), one]);
                body.extend(vec![chained; kept]);
                body.push(last);
                let case = Case::new(body.into_iter().map(Part::Paragraph).collect());
                let case = case.numbered(false);
                let what = format!("{borders:?} {space:?} {kept}");
                assert_eq!(faults(&case), Vec::<String>::new(), "{what}");
                let pages = pages(&case.document(true));
                let stay = 6 - kept;
                let first = (0..stay).collect();
                let second = (stay..=stay + kept).collect();
                assert_eq!(drawn(&pages[0]), (first, 3), "{what}");
                assert_eq!(drawn(&pages[1]), (second, 2 * kept + 1), "{what}");
            }
        }
    }
}

#[test]
fn the_fill_of_a_space_is_behind_the_paragraph_above_it_in_the_same_colour_too() {
    // Two paragraphs of one colour, in every story: the fill of the space between them comes
    // before that of the upper one, which that paragraph draws first, though the lower one's
    // is as wide and has the same colour.
    let pair = || vec![shaded(1, (0.0, 12.0), None), shaded(1, (0.0, 0.0), None)];
    let noted = Shaded {
        note: pair(),
        ..shaded(1, (0.0, 0.0), None)
    };
    let mut case = Case::new(vec![
        Part::Row(vec![pair(), pair()]),
        Part::Paragraph(noted),
    ]);
    case.header = pair();
    case.height = 300.0;
    let case = case.numbered(true);
    assert_eq!(faults(&case), Vec::<String>::new());
    assert_eq!(drawn(&pages(&case.document(true))[0]).1, 4 * 3 + 1);

    // And in a text box.
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let pair = Case::new(pair().into_iter().map(Part::Paragraph).collect()).numbered(true);
    let paragraphs = pair.paragraphs();
    let blocks = paragraphs.iter().map(|(it, _)| it.block(style, None, true));
    let text_box = TextBox::new().with_blocks(blocks.collect::<Vec<_>>());
    let object = InlineObject::new(
        ObjectContent::text_box(text_box),
        Size::new(Pt(200.0), Pt(100.0)),
    );
    let holder = Paragraph::new(style).with_inlines([Inline::Object(object)]);
    document.add_section(Section::new(PageSetup::default()).with_blocks([holder.into()]));
    let page = &pages(&document)[0];
    let (parts, fills) = (parts_of(page), fills_of(page).1);
    assert_eq!(
        fill_faults(&paragraphs, &parts, &fills),
        Vec::<String>::new()
    );
    assert_eq!(fills.len(), 3);
}

#[test]
fn a_header_cut_at_what_headers_draw_keeps_the_text_above_the_fill_it_leaves_out() {
    // Two shaded paragraphs with space between them: the first costs a fill, a run and its
    // five glyphs, the second the fill of the space as well. Where what is left holds the first
    // only, that is drawn whole, and nothing of the second; and the text of the body stays.
    let text = Shaded {
        lines: 1,
        ..Shaded::default()
    };
    let mut case = Case::new(vec![Part::Paragraph(text)]);
    case.header = vec![shaded(1, (0.0, 6.0), None); 2];
    let document = case.numbered(false).document(true);
    let book = book(vec![minimal()]);
    for (budget, wanted) in [
        (15, (vec![0, 1, 2], 3)),
        (14, (vec![0, 2], 1)),
        (7, (vec![0, 2], 1)),
        (6, (vec![2], 0)),
    ] {
        let laid = paginate_with(
            &document,
            &mut Fonts::new(&book),
            &mut Shaper::new(),
            10,
            (budget, MAX_FRAME_LAID, MAX_TABLE_REDRAWN),
            Vec::new,
        );
        let page = &laid.expect("pages").sink[0];
        let (mut numbers, fills) = drawn(page);
        numbers.sort_unstable();
        assert_eq!((numbers, fills), wanted, "{budget}");
    }
}

#[test]
fn the_fill_between_two_footnotes_lies_behind_the_upper_one() {
    // The footnotes of a page share one box, so the space between two is filled as that
    // between two paragraphs of one is, behind what the upper one draws there: notes of one
    // paragraph and of two, of a line and of two, with the text above them shaded or not.
    for borders in [None, Some(BorderStyle::Single), Some(BorderStyle::Triple)] {
        for (paragraphs, lines) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
            for fill in [None, Some(Color::BLACK)] {
                let noted = || {
                    let mut it = shaded(1, (0.0, 0.0), None);
                    it.fill = fill;
                    it.note = vec![shaded(lines, (6.0, 3.0), borders); paragraphs];
                    Part::Paragraph(it)
                };
                let mut case = Case::new(vec![noted(), noted()]);
                case.height = 400.0;
                let case = case.numbered(false);
                let faults = faults(&case);
                assert!(faults.is_empty(), "{faults:#?}\n{case:?}");
                // One behind each paragraph of the notes, and one between any two of them.
                let pages = pages(&case.document(true));
                let fills: usize = pages.iter().map(|page| drawn(page).1).sum();
                let of_text = if fill.is_some() { 2 } else { 0 };
                assert_eq!(fills, of_text + 2 * (2 * paragraphs) - 1, "{case:?}");
            }
        }
    }
}
