//! Endnotes in the flow of the body (`pages::endnotes`): pages of 300 by 200 pt with margins
//! of 20, so a body from 20 to 180 down, which holds eight exact lines of 20 pt of the test
//! font at 10 pt. A line's baseline is 16 pt below its top, a separator's line 2.25 pt above
//! where that baseline would be, and a note's number 3 pt above its line's.

use officewright_core::{PageSize, Pt};

use super::{Page, Paginated, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, BreakClear, Cell, Document, Field, FieldKind, HeaderFooterSet,
    HorizontalAnchor, ImageData, ImageFormat, Inline, InlineObject, Level, LevelTextPart,
    LineSpacing, ListDefinition, ListInstance, ListItem, Margins, Note, NoteId, NoteKind,
    NoteSeparators, ObjectContent, PageSetup, Paragraph, ParagraphProps, Picture, Row, RunFonts,
    RunStyle, RunStyleId, Section, Size, Spacing, Table, TextBox, VerticalAnchor, VerticalPosition,
    Wrap,
};
use crate::report::{LayoutReport, ReportKind};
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

/// Exact lines of 20 pt, without widow control.
fn exact() -> ParagraphProps {
    ParagraphProps::default()
        .with_widow_control(false)
        .with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(0.0))
                .with_after(Pt(0.0)),
        )
}

/// A document with the styles of its text, of its notes' numbers and of hidden text.
struct Notes {
    document: Document,
    text: RunStyleId,
    mark: RunStyleId,
    hidden: RunStyleId,
}

impl Notes {
    /// With the separator of endnotes a line of 20 pt.
    fn new() -> Self {
        let mut document = Document::default();
        let style = RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0));
        let text = document.add_run_style(style.clone());
        let mark =
            document.add_run_style(style.clone().with_vertical(VerticalPosition::Superscript));
        let hidden = document.add_run_style(style.with_hidden(true));
        document.set_note_separators(
            NoteKind::Endnote,
            NoteSeparators::default().with_separator([Paragraph::new(text)
                .with_props(exact())
                .with_inlines([Inline::separator(text)])
                .into()]),
        );
        Self {
            document,
            text,
            mark,
            hidden,
        }
    }

    /// With a line of 20 pt for each of the separators, `space` after them, and the
    /// continuation notice `C` in a line `notice` high, if it is given.
    fn going_on(space: f64, notice: Option<f64>) -> Self {
        let mut notes = Self::new();
        let line = |inline: Inline, height: f64, after: f64| -> Block {
            let spacing = Spacing::default()
                .with_line(LineSpacing::Exact(Pt(height)))
                .with_before(Pt(0.0))
                .with_after(Pt(after));
            notes
                .paragraph(vec![inline])
                .with_props(exact().with_spacing(spacing))
                .into()
        };
        let mut separators = NoteSeparators::default()
            .with_separator([line(Inline::separator(notes.text), 20.0, space)])
            .with_continuation_separator([line(
                Inline::continuation_separator(notes.text),
                20.0,
                space,
            )]);
        if let Some(height) = notice {
            let text = Inline::text("C", notes.text);
            separators = separators.with_continuation_notice([line(text, height, 0.0)]);
        }
        notes
            .document
            .set_note_separators(NoteKind::Endnote, separators);
        notes
    }

    fn paragraph(&self, inlines: Vec<Inline>) -> Paragraph {
        Paragraph::new(self.text)
            .with_props(exact())
            .with_inlines(inlines)
    }

    /// `count` lines of `text`, starting with `inlines`.
    fn lines(&self, mut inlines: Vec<Inline>, text: &str, count: usize) -> Paragraph {
        for line in 0..count {
            if line > 0 {
                inlines.push(Inline::line_break(BreakClear::None, self.text));
            }
            inlines.push(Inline::text(text, self.text));
        }
        self.paragraph(inlines)
    }

    /// An endnote of `count` lines of `text`, the first starting with its number.
    fn endnote(&mut self, text: &str, count: usize) -> NoteId {
        let content = self.lines(vec![Inline::note_number(self.mark)], text, count);
        self.document
            .add_note(Note::new(NoteKind::Endnote, [content.into()]))
    }

    /// `A`, then the references to `notes`.
    fn referencing(&self, notes: &[NoteId]) -> Block {
        let mut inlines = vec![Inline::text("A", self.text)];
        inlines.extend(
            notes
                .iter()
                .map(|&note| Inline::note_reference(note, false, self.text)),
        );
        self.paragraph(inlines).into()
    }

    fn section(&mut self, blocks: Vec<Block>) {
        self.document
            .add_section(Section::new(setup()).with_blocks(blocks));
    }

    /// The pages, each with what it draws in order: `---` for a separator's line, else the
    /// text, with the line's place or the text's baseline.
    fn pages(&self) -> Vec<Vec<(String, f64)>> {
        self.laid().0.pages.iter().map(drawn).collect()
    }

    fn laid(&self) -> (Paginated, LayoutReport) {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let laid = paginate(&self.document, &mut fonts, &mut Shaper::new(), 50).expect("pages");
        (laid, fonts.into_report())
    }
}

fn drawn(page: &Page) -> Vec<(String, f64)> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Line(line) => Some(("---".to_owned(), line.from.y.0)),
            DisplayItem::Glyphs(run) => Some((
                run.clusters.iter().map(|c| c.text.as_str()).collect(),
                run.origin.y.0,
            )),
            _ => None,
        })
        .collect()
}

fn at(text: &str, y: f64) -> (String, f64) {
    (text.to_owned(), y)
}

fn table(cell: Block) -> Block {
    Table::default()
        .with_grid([Pt(100.0)])
        .with_rows([Row::default().with_cells([Cell::default().with_blocks([cell])])])
        .into()
}

#[test]
fn endnotes_follow_the_last_line_of_the_document_under_their_separator() {
    // As `E-endnote-doc-end` lays them out: a section with a note, then one on the next page
    // with two references in its second line; the notes, the last of two lines, go under the
    // third line of the last page, not to its bottom, and not to the first section's page.
    let mut notes = Notes::new();
    let [first, second] = [1, 1].map(|count| notes.endnote("E", count));
    let third = notes.endnote("E", 2);
    let line = |notes: &Notes| -> Block { notes.lines(Vec::new(), "A", 1).into() };
    let blocks = vec![line(&notes), notes.referencing(&[first]), line(&notes)];
    notes.section(blocks);
    let blocks = vec![
        line(&notes),
        notes.referencing(&[second, third]),
        line(&notes),
    ];
    notes.section(blocks);
    assert_eq!(
        notes.pages(),
        [
            vec![at("A", 36.0), at("Ai", 56.0), at("A", 76.0)],
            vec![
                at("A", 36.0),
                at("Aii", 56.0),
                at("iii", 56.0),
                at("A", 76.0),
                at("---", 93.75),
                at("i", 113.0),
                at("E", 116.0),
                at("ii", 133.0),
                at("E", 136.0),
                at("iii", 153.0),
                at("E", 156.0),
                at("E", 176.0),
            ]
        ]
    );
}

#[test]
fn endnotes_after_a_full_page_start_the_next_with_their_separator() {
    // As `E-endnote-doc-end-full` lays them out: eight lines fill the page, and both notes
    // go to the next with the separator.
    let mut notes = Notes::new();
    let pair = [(); 2].map(|()| notes.endnote("E", 1));
    let blocks = vec![
        notes.lines(Vec::new(), "A", 7).into(),
        notes.referencing(&pair),
    ];
    notes.section(blocks);
    let pages = notes.pages();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0][7..], [at("Ai", 176.0), at("ii", 176.0)]);
    assert_eq!(
        pages[1],
        [
            at("---", 33.75),
            at("i", 53.0),
            at("E", 56.0),
            at("ii", 73.0),
            at("E", 76.0),
        ]
    );
}

#[test]
fn the_separator_goes_to_the_next_page_with_the_first_note() {
    // Seven lines leave room for the separator alone, which does not stay there without a
    // line of a note.
    let mut notes = Notes::new();
    let note = notes.endnote("E", 1);
    let blocks = vec![
        notes.lines(Vec::new(), "A", 6).into(),
        notes.referencing(&[note]),
    ];
    notes.section(blocks);
    let pages = notes.pages();
    assert_eq!(pages[0][6..], [at("Ai", 156.0)]);
    assert_eq!(pages[1], [at("---", 33.75), at("i", 53.0), at("E", 56.0)]);
}

#[test]
fn a_document_without_references_to_endnotes_draws_no_separator() {
    let mut notes = Notes::new();
    notes.endnote("E", 1);
    let block = notes.referencing(&[]);
    notes.section(vec![block]);
    assert_eq!(notes.pages(), [[at("A", 36.0)]]);
}

#[test]
fn endnotes_go_in_the_order_of_their_first_references_once_each() {
    // References in the text, in a cell and in a table nested in one, in the stored result of
    // a field, again to the first note, and those whose notes are not laid out: in hidden
    // text, in the stored result of a field the layout computes, and in a text box, which
    // Word ignores.
    let mut notes = Notes::new();
    let texts = ["AAA", "NN", "N", "C", "EE", "EEE", "NNN"];
    let [cell, nested, body, field, hidden, computed, boxed] =
        texts.map(|text| notes.endnote(text, 1));
    let style = notes.text;
    let result = |kind, note| {
        Inline::Field(
            Field::new(kind, style).with_result([Inline::note_reference(note, false, style)]),
        )
    };
    let text_box = TextBox::default().with_blocks([notes.referencing(&[boxed])]);
    let blocks = vec![
        notes.referencing(&[body]),
        table(notes.referencing(&[cell])),
        table(table(notes.referencing(&[nested, body]))),
        notes
            .paragraph(vec![
                result(FieldKind::Other("QUOTE".into()), field),
                result(FieldKind::Page, computed),
                Inline::note_reference(hidden, false, notes.hidden),
                Inline::Object(InlineObject::new(
                    ObjectContent::TextBox(Box::new(text_box)),
                    Size::new(Pt(10.0), Pt(10.0)),
                )),
            ])
            .into(),
    ];
    notes.section(blocks);
    let laid: Vec<String> = notes
        .pages()
        .concat()
        .into_iter()
        .map(|(text, _)| text)
        .skip_while(|text| text != "---")
        .filter(|text| texts.contains(&text.as_str()))
        .collect();
    assert_eq!(laid, ["N", "AAA", "NN", "C"]);
}

#[test]
fn an_endnote_shows_its_reference_s_number_and_none_for_a_custom_mark() {
    // The second of three references has a mark of its own, `C`: its note shows no number,
    // and the third is number two. A header that asks for a note's number, and is laid out
    // for each page as it has a page number, shows none on the page that the first note makes.
    let mut notes = Notes::new();
    let [first, marked, last] = ["E", "N", "E"].map(|text| notes.endnote(text, 1));
    let style = notes.text;
    let mark = vec![
        Inline::note_reference(marked, true, style),
        Inline::text("C", style),
    ];
    let blocks = vec![
        notes.lines(Vec::new(), "A", 4).into(),
        notes.referencing(&[first]),
        notes.paragraph(mark).into(),
        notes.referencing(&[last]),
    ];
    let header = Paragraph::new(style).with_props(exact()).with_inlines([
        Inline::note_number(style),
        Inline::Field(Field::new(FieldKind::Page, style)),
    ]);
    let page = setup().with_margins(setup().margins().with_header(Pt(0.0)));
    notes.document.add_section(
        Section::new(page)
            .with_headers(HeaderFooterSet::default().with_primary([header.into()]))
            .with_blocks(blocks),
    );
    let pages = notes.pages();
    assert_eq!(
        pages[0][5..],
        [at("Ai", 116.0), at("C", 136.0), at("Aii", 156.0)]
    );
    assert_eq!(
        pages[1],
        [
            at("2", 16.0),
            at("---", 33.75),
            at("i", 53.0),
            at("E", 56.0),
            at("N", 76.0),
            at("ii", 93.0),
            at("E", 96.0)
        ]
    );
}

#[test]
fn an_endnote_laid_out_again_keeps_its_number() {
    // Around a picture it anchors, on the page it goes on to and with the number of that
    // page.
    let mut notes = Notes::new();
    let image = notes
        .document
        .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let (text, mark) = (notes.text, notes.mark);
    let picture = Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(20.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(Wrap::Square),
    );
    let content = notes.paragraph(vec![
        picture,
        Inline::note_number(mark),
        Inline::text("E", text),
        Inline::Field(Field::new(FieldKind::Page, text)),
    ]);
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [content.into()]));
    let blocks = vec![
        notes.lines(Vec::new(), "A", 6).into(),
        notes.referencing(&[note]),
    ];
    notes.section(blocks);
    let (laid, _) = notes.laid();
    let texts: Vec<_> = laid.pages[1]
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::Glyphs(run) => Some((
                run.clusters
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>(),
                run.origin.x.0,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(texts[0], ("i".to_owned(), 70.0));
    assert_eq!(
        texts.last().map(|(text, _)| text.ends_with('2')),
        Some(true)
    );
}

#[test]
fn an_endnote_whose_last_lines_move_keeps_its_number() {
    // The first note, of five lines the first two beside a picture, is kept with the second,
    // whose two lines are kept together and fit only on the next page: the last line goes
    // there with them, and the lines that stay, laid out again around the picture, still
    // start with the number of their note.
    let mut notes = Notes::new();
    let image = notes
        .document
        .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let picture = Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(40.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(Wrap::Square),
    );
    let number = Inline::note_number(notes.mark);
    let first = notes
        .lines(vec![picture, number.clone()], "E", 5)
        .with_props(exact().with_keep_next(true));
    let second = notes
        .lines(vec![number], "N", 2)
        .with_props(exact().with_keep_lines(true));
    let pair = [first, second].map(|content| {
        notes
            .document
            .add_note(Note::new(NoteKind::Endnote, [content.into()]))
    });
    let block = notes.referencing(&pair);
    notes.section(vec![block]);
    let pages = notes.pages();
    assert_eq!(
        pages[0][3..],
        [
            at("i", 73.0),
            at("E", 76.0),
            at("E", 96.0),
            at("E", 116.0),
            at("E", 136.0)
        ]
    );
    assert_eq!(
        pages[1],
        [at("E", 36.0), at("ii", 53.0), at("N", 56.0), at("N", 76.0)]
    );
}

#[test]
fn endnotes_of_every_section_are_laid_out_as_text_of_the_last() {
    // The last section, whose body starts 40 pt from the page's edge in place of 20, fills
    // its page: the note of the first goes to another page of the last.
    let mut notes = Notes::new();
    let note = notes.endnote("E", 1);
    let block = notes.referencing(&[note]);
    notes.section(vec![block]);
    let lines = notes.lines(Vec::new(), "A", 8).into();
    let page = setup().with_margins(setup().margins().with_left(Pt(40.0)));
    notes
        .document
        .add_section(Section::new(page).with_blocks(vec![lines]));
    let (laid, _) = notes.laid();
    let pages: Vec<_> = laid
        .pages
        .iter()
        .map(|page| (page.section, page.body.left))
        .collect();
    assert_eq!(pages, [(0, Pt(20.0)), (1, Pt(40.0)), (1, Pt(40.0))]);
}

#[test]
fn the_lists_of_each_endnote_count_from_their_start() {
    let mut notes = Notes::new();
    let level = Level::default()
        .with_text([LevelTextPart::Placeholder(0)])
        .with_start(1);
    let list = notes
        .document
        .add_list(ListDefinition::default().with_levels([level]));
    let instance = notes.document.add_list_instance(ListInstance::new(list));
    let style = notes.text;
    let item = |notes: &Notes| -> Block {
        notes
            .paragraph(vec![Inline::text("E", style)])
            .with_list(Some(ListItem::new(instance, 0, style)))
            .into()
    };
    let content = [item(&notes), item(&notes)];
    let pair = [(); 2].map(|()| {
        notes
            .document
            .add_note(Note::new(NoteKind::Endnote, content.clone()))
    });
    let blocks = vec![item(&notes), notes.referencing(&pair)];
    notes.section(blocks);
    let labels: Vec<String> = notes
        .pages()
        .concat()
        .into_iter()
        .map(|(text, _)| text)
        .filter(|text| ["1", "2", "3", "4", "5"].contains(&text.as_str()))
        .collect();
    assert_eq!(labels, ["1", "1", "2", "1", "2"]);
}

type Drawn = Vec<Vec<(String, f64)>>;

/// The pages of `A` with the references to notes of `contents`, which follow it, and what
/// the report says of what does not fit.
fn referenced(mut notes: Notes, contents: Vec<Vec<Block>>) -> (Drawn, Vec<String>) {
    let mut inlines = vec![Inline::text("A", notes.text)];
    for content in contents {
        let note = notes
            .document
            .add_note(Note::new(NoteKind::Endnote, content));
        inlines.push(Inline::note_reference(note, true, notes.text));
    }
    let block = notes.paragraph(inlines).into();
    notes.section(vec![block]);
    let (laid, report) = notes.laid();
    let overflows = report
        .entries()
        .iter()
        .filter(|entry| entry.kind() == ReportKind::Overflow)
        .map(|entry| entry.message().to_owned())
        .collect();
    (laid.pages.iter().map(drawn).collect(), overflows)
}

/// The same for notes of a paragraph each, of `counts` lines, all of which fit.
fn going_on(notes: Notes, counts: &[usize]) -> Drawn {
    let contents = counts
        .iter()
        .map(|&count| vec![notes.lines(Vec::new(), "E", count).into()])
        .collect();
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [""; 0]);
    pages
}

/// `count` lines of `text`, the first with its baseline at `y`.
fn run_of(text: &str, count: usize, y: f64) -> Vec<(String, f64)> {
    (0..count)
        .map(|line| at(text, y + 20.0 * line as f64))
        .collect()
}

#[test]
fn endnotes_go_on_under_their_continuation_separator() {
    // Notes of 4 and 5 lines under two lines of the first page: six lines of them stay, and
    // the last three go on under the continuation separator.
    let pages = going_on(Notes::going_on(0.0, None), &[4, 5]);
    let first = [vec![at("A", 36.0), at("---", 53.75)], run_of("E", 6, 76.0)].concat();
    assert_eq!(
        pages,
        [
            first.clone(),
            [vec![at("---", 33.75)], run_of("E", 3, 56.0)].concat()
        ]
    );
    // The same where the page ends between two notes, and on every page they go on to.
    let pages = going_on(Notes::going_on(0.0, None), &[6, 10]);
    assert_eq!(
        pages,
        [
            first,
            [vec![at("---", 33.75)], run_of("E", 7, 56.0)].concat(),
            [vec![at("---", 33.75)], run_of("E", 3, 56.0)].concat()
        ]
    );
}

#[test]
fn endnotes_none_of_which_fit_under_the_text_start_the_next_page_anew() {
    // The separator alone was on the page before: the one above them is that again.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let note = notes.endnote("E", 1);
    let blocks = vec![
        notes.lines(Vec::new(), "A", 6).into(),
        notes.referencing(&[note]),
    ];
    notes.section(blocks);
    // The continuation separator would span the body, and the separator a third of a line.
    let (laid, _) = notes.laid();
    let widths: Vec<Vec<f64>> = laid
        .pages
        .iter()
        .map(|page| {
            page.items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Line(line) => Some(line.to.x.0 - line.from.x.0),
                    _ => None,
                })
                .collect()
        })
        .collect();
    assert_eq!(widths, [vec![], vec![144.0]]);
    assert_eq!(
        drawn(&laid.pages[1]),
        [at("---", 33.75), at("i", 53.0), at("E", 56.0)]
    );
}

#[test]
fn the_space_under_the_continuation_separator_is_that_between_paragraphs() {
    // 10 pt after the separators and notes with 6, then 14, before: under the first separator
    // 10, or 14, whichever is more, and so under the continuation one where a note starts
    // there; where one goes on, the 10 after the separator.
    let spaced = |before: f64| {
        exact().with_spacing(
            Spacing::default()
                .with_line(LineSpacing::Exact(Pt(20.0)))
                .with_before(Pt(before))
                .with_after(Pt(0.0)),
        )
    };
    let laid = |before: f64, counts: [usize; 2]| {
        let notes = Notes::going_on(10.0, None);
        let contents = counts
            .map(|count| {
                let content = notes.lines(Vec::new(), "E", count);
                vec![content.with_props(spaced(before)).into()]
            })
            .to_vec();
        referenced(notes, contents).0
    };
    for (before, counts, first, next) in [
        (6.0, [5, 1], 86.0, 66.0),
        (14.0, [5, 1], 90.0, 70.0),
        (14.0, [6, 1], 90.0, 66.0),
    ] {
        let pages = laid(before, counts);
        assert_eq!(pages[0][2], at("E", first), "{before} {counts:?}");
        assert_eq!(pages[1][1], at("E", next), "{before} {counts:?}");
    }
}

#[test]
fn the_continuation_notice_takes_its_room_only_where_endnotes_go_on() {
    // Six lines of notes fit under the text of the first page with nothing going on. With a
    // seventh, the notice takes the last line's place there, and has none on the last page.
    let notes = || Notes::going_on(0.0, Some(20.0));
    let top = || vec![at("A", 36.0), at("---", 53.75)];
    assert_eq!(
        going_on(notes(), &[4, 2]),
        [[top(), run_of("E", 6, 76.0)].concat()]
    );
    let goes_on = |rest: usize| {
        [
            [top(), run_of("E", 5, 76.0), vec![at("C", 176.0)]].concat(),
            [vec![at("---", 33.75)], run_of("E", rest, 56.0)].concat(),
        ]
    };
    assert_eq!(going_on(notes(), &[4, 3]), goes_on(2));
    assert_eq!(going_on(notes(), &[7]), goes_on(2));
    assert_eq!(going_on(notes(), &[5, 1, 1]), goes_on(2));
    // On a page between, both; seven lines fit the last page whole.
    assert_eq!(going_on(notes(), &[5, 7]), goes_on(7));
    assert_eq!(going_on(notes(), &[12]), goes_on(7));
    let pages = going_on(notes(), &[5, 8]);
    assert_eq!(
        pages[1..],
        [
            [
                vec![at("---", 33.75)],
                run_of("E", 6, 56.0),
                vec![at("C", 176.0)]
            ]
            .concat(),
            [vec![at("---", 33.75)], run_of("E", 2, 56.0)].concat(),
        ]
    );
}

#[test]
fn a_page_break_in_endnotes_sends_the_rest_on_and_one_at_their_end_nothing() {
    // Two notes of a line that would fit on the page: the first ends in a page break, or the
    // second starts a page, or the second ends in a break with nothing after it.
    let page_break = |notes: &Notes| -> Block {
        notes
            .paragraph(vec![
                Inline::text("E", notes.text),
                Inline::page_break(notes.text),
            ])
            .into()
    };
    let plain = |notes: &Notes| notes.lines(Vec::new(), "E", 1);
    let first = [at("A", 36.0), at("---", 53.75), at("E", 76.0)];
    let on = [
        [&first[..], &[at("C", 96.0)]].concat(),
        vec![at("---", 33.75), at("E", 56.0)],
    ];
    let notes = Notes::going_on(0.0, Some(20.0));
    let contents = vec![vec![page_break(&notes)], vec![plain(&notes).into()]];
    assert_eq!(referenced(notes, contents), (on.to_vec(), Vec::new()));
    let notes = Notes::going_on(0.0, Some(20.0));
    let starting = plain(&notes).with_props(exact().with_page_break_before(true));
    let contents = vec![vec![plain(&notes).into()], vec![starting.into()]];
    assert_eq!(referenced(notes, contents), (on.to_vec(), Vec::new()));
    let notes = Notes::going_on(0.0, Some(20.0));
    let contents = vec![vec![plain(&notes).into()], vec![page_break(&notes)]];
    let whole = [&first[..], &[at("E", 96.0)]].concat();
    assert_eq!(referenced(notes, contents), (vec![whole], Vec::new()));
}

#[test]
fn a_continuation_notice_that_does_not_fit_is_left_out_and_reported() {
    // A notice of 150 pt fits under no line of the pages the notes go on from: their lines
    // take its place, and no line is lost.
    let notes = Notes::going_on(0.0, Some(150.0));
    let contents = vec![vec![notes.lines(Vec::new(), "E", 16).into()]];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(
        pages.iter().map(|page| page.len() - 1).collect::<Vec<_>>(),
        [0, 7, 7, 2]
    );
    assert_eq!(
        overflows,
        [
            "the continuation notice of endnotes is left out on a page where it does not fit \
          under them"
        ]
    );
}

#[test]
fn a_table_of_an_endnote_goes_on_under_the_continuation_separator() {
    // Rows of a line, the first repeated as a header row: five stay with the notice, and on
    // the next page the header row comes under the continuation separator, then the rest.
    let notes = Notes::going_on(0.0, Some(20.0));
    let row = |text: &str| {
        let line = notes.lines(Vec::new(), text, 1).into();
        Row::default().with_cells([Cell::default().with_blocks([line])])
    };
    let mut rows = vec![row("N").with_header(true)];
    rows.extend((0..6).map(|_| row("E")));
    let table: Block = Table::default()
        .with_grid([Pt(100.0)])
        .with_rows(rows)
        .into();
    let contents = vec![vec![table]];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [""; 0]);
    assert_eq!(
        pages,
        [
            [
                vec![at("A", 36.0), at("---", 53.75), at("N", 76.0)],
                run_of("E", 4, 96.0),
                vec![at("C", 176.0)]
            ]
            .concat(),
            [vec![at("---", 33.75), at("N", 56.0)], run_of("E", 2, 76.0)].concat()
        ]
    );
}

#[test]
fn header_rows_of_an_endnote_s_table_take_no_more_than_the_continuation_separator_leaves() {
    // A header row, a row of a line and one of seven that is not cut: the last fits the page
    // it goes on to only without the header row, as the separator takes a line of its eight.
    let notes = Notes::going_on(0.0, Some(20.0));
    let row = |text: &str, count: usize| {
        let lines = notes.lines(Vec::new(), text, count).into();
        Row::default().with_cells([Cell::default().with_blocks([lines])])
    };
    let table: Block = Table::default()
        .with_grid([Pt(100.0)])
        .with_rows([
            row("N", 1).with_header(true),
            row("E", 1),
            row("E", 7).with_cant_split(true),
        ])
        .into();
    let contents = vec![vec![table]];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [""; 0]);
    assert_eq!(
        pages,
        [
            vec![
                at("A", 36.0),
                at("---", 53.75),
                at("N", 76.0),
                at("E", 96.0),
                at("C", 116.0)
            ],
            [vec![at("---", 33.75)], run_of("E", 7, 56.0)].concat()
        ]
    );
}

#[test]
fn a_table_of_an_endnote_alone_on_its_page_is_not_cut_for_the_notice() {
    // The first note leaves a row of seven lines that may not be cut the whole page it goes
    // on to, which it fills: the notice, with one more row to come, is left out.
    let notes = Notes::going_on(0.0, Some(20.0));
    let row = |count: usize| {
        let lines = notes.lines(Vec::new(), "E", count).into();
        Row::default()
            .with_cells([Cell::default().with_blocks([lines])])
            .with_cant_split(true)
    };
    let table: Block = Table::default()
        .with_grid([Pt(100.0)])
        .with_rows([row(7), row(1)])
        .into();
    let first = notes.lines(Vec::new(), "N", 5).into();
    let contents = vec![vec![first], vec![table]];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(
        pages[1..],
        [
            [vec![at("---", 33.75)], run_of("E", 7, 56.0)].concat(),
            vec![at("---", 33.75), at("E", 56.0)]
        ]
    );
    assert_eq!(
        overflows,
        [
            "the continuation notice of endnotes is left out on a page where it does not fit \
          under them"
        ]
    );
}

#[test]
fn an_endnote_laid_out_again_for_another_page_leaves_the_notice_its_room() {
    // The second note, of three lines kept together, shows its page's number: it fits the
    // first page only in the room of the notice, so it goes to the next, whose rest fits
    // whole. Laid out again for that page, it does not come back into that room.
    let notes = Notes::going_on(0.0, Some(20.0));
    let page = Inline::Field(Field::new(FieldKind::Page, notes.text));
    let kept = notes
        .lines(vec![page], "E", 3)
        .with_props(exact().with_keep_lines(true));
    let contents = vec![
        vec![notes.lines(Vec::new(), "E", 3).into()],
        vec![kept.into()],
        vec![notes.lines(Vec::new(), "N", 1).into()],
    ];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [""; 0]);
    assert_eq!(
        pages,
        [
            [
                vec![at("A", 36.0), at("---", 53.75)],
                run_of("E", 3, 76.0),
                vec![at("C", 136.0)]
            ]
            .concat(),
            [
                vec![at("---", 33.75), at("2E", 56.0)],
                run_of("E", 2, 76.0),
                vec![at("N", 116.0)]
            ]
            .concat()
        ]
    );
}

#[test]
fn an_endnote_no_page_holds_under_the_separator_starts_the_next_without_going_on() {
    // Eight lines kept together fill a page: they leave the separator alone at the top of
    // the page before, which holds no notice, and have no continuation separator above.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let kept = notes
        .lines(Vec::new(), "E", 8)
        .with_props(exact().with_keep_lines(true));
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [kept.into()]));
    let blocks = vec![
        notes.lines(Vec::new(), "A", 7).into(),
        notes.referencing(&[note]),
    ];
    notes.section(blocks);
    let pages = notes.pages();
    assert_eq!(pages[1..], [vec![at("---", 33.75)], run_of("E", 8, 36.0)]);
}

#[test]
fn the_spaces_between_endnotes_and_above_the_notice_count_for_its_room() {
    // Two notes of three lines, 6 pt between them, are taller than the six lines left, so the
    // notice needs its line and the 15 pt before it: the 6 pt and a line of the second note
    // do not fit above that, by 1 pt, and only the first note stays.
    let mut notes = Notes::going_on(0.0, None);
    let spaced = |content: Paragraph, before: f64| -> Block {
        content
            .with_props(
                exact().with_spacing(
                    Spacing::default()
                        .with_line(LineSpacing::Exact(Pt(20.0)))
                        .with_before(Pt(before))
                        .with_after(Pt(0.0)),
                ),
            )
            .into()
    };
    let notice = spaced(notes.lines(Vec::new(), "C", 1), 15.0);
    let separators = notes
        .document
        .note_separators(NoteKind::Endnote)
        .clone()
        .with_continuation_notice([notice]);
    notes
        .document
        .set_note_separators(NoteKind::Endnote, separators);
    let first = notes.lines(Vec::new(), "E", 3).into();
    let second = spaced(notes.lines(Vec::new(), "E", 3), 6.0);
    let contents = vec![vec![first], vec![second]];
    let (pages, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [""; 0]);
    assert_eq!(
        pages,
        [
            [
                vec![at("A", 36.0), at("---", 53.75)],
                run_of("E", 3, 76.0),
                vec![at("C", 151.0)]
            ]
            .concat(),
            [vec![at("---", 33.75)], run_of("E", 3, 62.0)].concat()
        ]
    );
}

#[test]
fn endnotes_beside_a_footnote_going_on_go_to_the_next_page_for_their_notice() {
    // The rest of a footnote leaves the endnotes three lines of the second page: under the
    // separator, a line of them and a notice of 30 pt do not fit, but do on the next page,
    // which has more room, where the notes fit whole.
    let mut notes = Notes::going_on(0.0, Some(30.0));
    let foot = notes.lines(Vec::new(), "N", 12).into();
    let foot = notes
        .document
        .add_note(Note::new(NoteKind::Footnote, [foot]));
    let end = notes.lines(Vec::new(), "E", 3).into();
    let end = notes.document.add_note(Note::new(NoteKind::Endnote, [end]));
    let mark = |note| Inline::note_reference(note, true, notes.text);
    let block = notes
        .paragraph(vec![Inline::text("A", notes.text), mark(foot), mark(end)])
        .into();
    notes.section(vec![block]);
    assert_eq!(
        notes.pages(),
        [
            [vec![at("A", 36.0)], run_of("N", 7, 56.0)].concat(),
            run_of("N", 5, 96.0),
            [vec![at("---", 33.75)], run_of("E", 3, 56.0)].concat()
        ]
    );
}

#[test]
fn the_continuation_notice_goes_above_the_footnotes_of_the_page() {
    // A footnote of a line, without a separator, takes the last line of the page: four
    // lines of the endnote and the notice go between it and the text.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let foot = notes.lines(Vec::new(), "N", 1).into();
    let foot = notes
        .document
        .add_note(Note::new(NoteKind::Footnote, [foot]));
    let end = notes.lines(Vec::new(), "E", 7).into();
    let end = notes.document.add_note(Note::new(NoteKind::Endnote, [end]));
    let mark = |note| Inline::note_reference(note, true, notes.text);
    let block = notes
        .paragraph(vec![Inline::text("A", notes.text), mark(foot), mark(end)])
        .into();
    notes.section(vec![block]);
    assert_eq!(
        notes.pages(),
        [
            [
                vec![at("A", 36.0), at("---", 53.75)],
                run_of("E", 4, 76.0),
                vec![at("C", 156.0), at("N", 176.0)]
            ]
            .concat(),
            [vec![at("---", 33.75)], run_of("E", 3, 56.0)].concat()
        ]
    );
}

#[test]
fn long_continuation_separators_are_left_out_past_their_budget() {
    // A separator of 30,000 characters of 0.01 pt is laid out once and drawn 33 times within
    // 2^20: the pages after the 33rd that notes go on to have none, which is reported.
    let mut notes = Notes::new();
    let small = notes.document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(0.01)),
    );
    let long = notes.paragraph(vec![Inline::text("A".repeat(30_000), small)]);
    let height = Spacing::default()
        .with_line(LineSpacing::Exact(Pt(1.0)))
        .with_before(Pt(0.0))
        .with_after(Pt(0.0));
    let long = long.with_props(exact().with_spacing(height));
    notes.document.set_note_separators(
        NoteKind::Endnote,
        NoteSeparators::default().with_continuation_separator([long.into()]),
    );
    let contents = vec![vec![notes.lines(Vec::new(), "E", 7 * 38).into()]];
    let (pages, overflows) = referenced(notes, contents);
    let drawn: Vec<bool> = pages[1..]
        .iter()
        .map(|page| page.iter().any(|(text, _)| text.starts_with('A')))
        .collect();
    assert_eq!(drawn.iter().filter(|&&drawn| drawn).count(), 33);
    assert!(drawn[..33].iter().all(|&drawn| drawn) && drawn.len() > 36);
    let tops: Vec<f64> = pages[1..]
        .iter()
        .filter_map(|page| page.iter().find(|(text, _)| text == "E").map(|&(_, y)| y))
        .collect();
    assert!(
        tops[..33].iter().all(|&y| y == tops[0] && y > 36.0)
            && tops[33..].iter().all(|&y| y == 36.0),
        "{tops:?}"
    );
    assert_eq!(
        overflows,
        [
            "separators and continuation notices of endnotes are left out past 1048576 glyphs, \
             characters, shapes and pieces on all pages together"
        ]
    );
}
