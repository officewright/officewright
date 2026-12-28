//! Endnotes in the flow of the body (`pages::endnotes`): pages of 300 by 200 pt with margins
//! of 20, so a body from 20 to 180 down, which holds eight exact lines of 20 pt of the test
//! font at 10 pt. A line's baseline is 16 pt below its top, a separator's line 2.25 pt above
//! where that baseline would be, and a note's number 3.5 pt above its line's.

use officewright_core::{Color, PageSize, Pt};

use super::tests::{empties, labelled, unseen};
use super::{Endnote, Page, Paginated, flow, paginate};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    AnchoredObject, Block, Border, BorderStyle, BreakClear, Cell, ColorValue, Columns, CompatMode,
    Document, DocumentSettings, Field, FieldKind, HeaderFooterSet, HorizontalAnchor,
    HorizontalPlacement, HorizontalReference, ImageData, ImageFormat, Inline, InlineObject, Level,
    LevelTextPart, LineSpacing, ListDefinition, ListInstance, ListItem, Margins, Note, NoteId,
    NoteKind, NotePosition, NoteProps, NoteSeparators, NumberFormat, ObjectContent, PageSetup,
    Paragraph, ParagraphBorders, ParagraphProps, Picture, Row, RowHeight, RunFonts, RunStyle,
    RunStyleId, Section, SectionStart, Shading, Size, Spacing, TabKind, TabLeader, TabStop, Table,
    TableLayout, TablePosition, TableProps, TextBox, VerticalAnchor, VerticalPlacement,
    VerticalPosition, VerticalReference, Wrap,
};
use crate::report::{LayoutReport, ReportKind};
use crate::shape::Shaper;
use crate::testing::{book, minimal, renamed, with_period};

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
        Self::of(DocumentSettings::default())
    }

    fn of(settings: DocumentSettings) -> Self {
        let mut document = Document::new(settings);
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
        Self::new().continued(space, notice)
    }

    /// The same as Word 2013 and later lay it out.
    fn going_on_2013(space: f64, notice: Option<f64>) -> Self {
        let settings = DocumentSettings::default().with_compat_mode(CompatMode::Word2013);
        Self::of(settings).continued(space, notice)
    }

    fn continued(self, space: f64, notice: Option<f64>) -> Self {
        let mut notes = self;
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

    /// Adds a section that starts as `start` says, with its endnotes at `position`.
    fn ending(&mut self, blocks: Vec<Block>, start: SectionStart, position: NotePosition) {
        let endnotes = NoteProps::endnotes().with_position(position);
        self.document.add_section(
            Section::new(setup())
                .with_start(start)
                .with_endnotes(endnotes)
                .with_blocks(blocks),
        );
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
                at("i", 112.5),
                at("E", 116.0),
                at("ii", 132.5),
                at("E", 136.0),
                at("iii", 152.5),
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
            at("i", 52.5),
            at("E", 56.0),
            at("ii", 72.5),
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
    assert_eq!(pages[1], [at("---", 33.75), at("i", 52.5), at("E", 56.0)]);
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
            at("i", 52.5),
            at("E", 56.0),
            at("N", 76.0),
            at("ii", 92.5),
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
            at("i", 72.5),
            at("E", 76.0),
            at("E", 96.0),
            at("E", 116.0),
            at("E", 136.0)
        ]
    );
    assert_eq!(
        pages[1],
        [at("E", 36.0), at("ii", 52.5), at("N", 56.0), at("N", 76.0)]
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
fn the_continuation_separator_takes_no_room_from_endnotes_in_word_2013() {
    // On the pages they go on to, eight lines of 20 pt go under the separator, as many as the
    // body holds without it, the last on the bottom margin of 20 pt; the older modes' seven
    // are in `endnotes_go_on_under_their_continuation_separator`.
    let top = [vec![at("A", 36.0), at("---", 53.75)], run_of("E", 6, 76.0)].concat();
    let under = |count: usize| [vec![at("---", 33.75)], run_of("E", count, 56.0)].concat();
    let notes = || Notes::going_on_2013(0.0, None);
    assert_eq!(going_on(notes(), &[14]), [top.clone(), under(8)]);
    assert_eq!(
        going_on(notes(), &[6, 10]),
        [top.clone(), under(8), under(2)]
    );
    // The notice goes as low, where the notes go on once more.
    let notes = || Notes::going_on_2013(0.0, Some(20.0));
    let noticed = |lines: Vec<(String, f64)>, y: f64| [lines, vec![at("C", y)]].concat();
    let first = noticed(top[..7].to_vec(), 176.0);
    assert_eq!(going_on(notes(), &[5, 8]), [first.clone(), under(8)]);
    assert_eq!(
        going_on(notes(), &[5, 9]),
        [first, noticed(under(7), 196.0), under(2)]
    );
    // A separator with 30 pt after it takes 50, and only 20 are left below the body: a line
    // more would go past the edge of the page.
    let pages = going_on(Notes::going_on_2013(30.0, None), &[4, 7]);
    let last = |page: &Vec<(String, f64)>| page.last().cloned();
    assert_eq!(last(&pages[1]), Some(at("E", 186.0)));
    assert_eq!(pages[1].len(), 6 + 1);
    // One of 10 pt with 10 after it takes 20 pt, the space included: eight lines again.
    let mut notes = Notes::going_on_2013(0.0, None);
    let spacing = Spacing::default()
        .with_line(LineSpacing::Exact(Pt(10.0)))
        .with_before(Pt(0.0))
        .with_after(Pt(10.0));
    let low = notes
        .paragraph(vec![Inline::continuation_separator(notes.text)])
        .with_props(exact().with_spacing(spacing));
    let separators = notes
        .document
        .note_separators(NoteKind::Endnote)
        .clone()
        .with_continuation_separator([low.into()]);
    notes
        .document
        .set_note_separators(NoteKind::Endnote, separators);
    let pages = going_on(notes, &[14]);
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[1][1..], run_of("E", 8, 56.0));
    // Rows go as low, those repeated as header rows included.
    let notes = Notes::going_on_2013(0.0, None);
    let row = |text: &str, count: usize| {
        let lines = notes.lines(Vec::new(), text, count).into();
        Row::default().with_cells([Cell::default().with_blocks([lines])])
    };
    let table: Block = Table::default()
        .with_grid([Pt(100.0)])
        .with_rows([
            row("N", 1).with_header(true),
            row("E", 5),
            row("E", 7).with_cant_split(true),
        ])
        .into();
    let (pages, overflows) = referenced(notes, vec![vec![table]]);
    assert_eq!(overflows, [""; 0]);
    let rows = [vec![at("N", 56.0)], run_of("E", 7, 76.0)].concat();
    assert_eq!(pages[1..], [[vec![at("---", 33.75)], rows].concat()]);
}

#[test]
fn only_endnotes_go_below_the_body_under_their_continuation_separator() {
    // In Word 2013 and later too, the text of the next section, right under the notes of the
    // one before, ends at the bottom of the body, where a line more of them would fit.
    let sections = |first: usize, inlines: &dyn Fn(&mut Notes) -> Vec<Inline>, text: usize| {
        let mut notes = Notes::going_on_2013(0.0, None);
        let content = notes.lines(Vec::new(), "E", first).into();
        let note = notes
            .document
            .add_note(Note::new(NoteKind::Endnote, [content]));
        let reference = Inline::note_reference(note, true, notes.text);
        let block = notes.lines(vec![reference], "A", 1).into();
        let end = NotePosition::SectionEnd;
        notes.ending(vec![block], SectionStart::NextPage, end);
        let inlines = inlines(&mut notes);
        let block = notes.lines(inlines, "A", text).into();
        notes.ending(vec![block], SectionStart::Continuous, end);
        notes.pages()[1..].to_vec()
    };
    let top = |count: usize| [vec![at("---", 33.75)], run_of("E", count, 56.0)].concat();
    assert_eq!(
        sections(11, &|_| Vec::new(), 3),
        [
            [top(5), run_of("A", 2, 156.0)].concat(),
            vec![at("A", 36.0)]
        ]
    );
    // Nor do they go lower above a footnote, which is at the bottom of the body.
    let noted = |notes: &mut Notes| {
        [(NoteKind::Footnote, "N", 1), (NoteKind::Endnote, "E", 3)]
            .map(|(kind, text, count)| {
                let content = notes.lines(Vec::new(), text, count).into();
                let note = notes.document.add_note(Note::new(kind, [content]));
                Inline::note_reference(note, true, notes.text)
            })
            .to_vec()
    };
    let mut beside = [top(2), vec![at("A", 96.0), at("---", 113.75)]].concat();
    beside.extend([at("E", 136.0), at("E", 156.0), at("N", 176.0)]);
    assert_eq!(sections(8, &noted, 1), [beside, top(1)]);
}

/// A page 200 pt high whose body ends at 140, with its footer `distance` from its bottom edge.
fn footed(distance: f64) -> Margins {
    let margins = setup().margins();
    margins
        .with_bottom(Pt(60.0))
        .with_header(Pt(0.0))
        .with_footer(Pt(distance))
}

/// Where the last text of each page ends but for its footer, the bottom of its line of 20 pt:
/// lines of an endnote, in the form `content` gives it, of a section with `margins` and what
/// `make` adds. The continuation separator above them takes 40 pt with the space after it, so
/// they may go down to 180 on the pages after the first.
fn ends_of(
    mut notes: Notes,
    margins: Margins,
    content: impl FnOnce(&Notes) -> Block,
    make: impl FnOnce(&mut Notes, Section) -> Section,
) -> Vec<f64> {
    let note = content(&notes);
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [note]));
    let block = notes.referencing(&[note]);
    let section = Section::new(setup().with_margins(margins)).with_blocks([block]);
    let section = make(&mut notes, section);
    notes.document.add_section(section);
    let (laid, report) = notes.laid();
    let overflow = |entry: &&crate::report::ReportEntry| entry.kind() == ReportKind::Overflow;
    assert_eq!(report.entries().iter().find(overflow), None);
    laid.pages
        .iter()
        .map(|page| {
            drawn(page)
                .iter()
                .filter(|(text, _)| text != "F")
                .map(|(_, y)| y + 4.0)
                .fold(0.0, f64::max)
        })
        .collect()
}

/// The footer of `count` lines of 20 pt.
fn footer(notes: &Notes, count: usize) -> HeaderFooterSet {
    HeaderFooterSet::default().with_primary([notes.lines(Vec::new(), "F", count).into()])
}

#[test]
fn endnotes_below_the_body_end_above_the_footer_of_their_page() {
    let lines = |notes: &Notes| notes.lines(Vec::new(), "E", 40).into();
    let notes = || Notes::going_on_2013(20.0, None);
    let below = |distance: f64, count: usize| {
        ends_of(notes(), footed(distance), lines, |notes, section| {
            section.with_footers(footer(notes, count))
        })[1..4]
            .to_vec()
    };
    // Without a footer, all of the separator's room is theirs; so it is with one that starts
    // where that ends.
    let bare = ends_of(notes(), footed(20.0), lines, |_, section| section);
    assert_eq!(bare[..4], [140.0, 180.0, 180.0, 180.0]);
    assert_eq!(below(0.0, 1), [180.0; 3]);
    // One from 160 on, and one from 155, leave a line of the two.
    assert_eq!(below(20.0, 1), [160.0; 3]);
    assert_eq!(below(25.0, 1), [140.0; 3]);
    // One that reaches past the margin ends the body at its top, 120, and one that does so
    // where the margin is fixed, over the body, takes no line of it.
    assert_eq!(below(20.0, 3), [120.0; 3]);
    let fixed = footed(20.0).with_bottom(Pt(-60.0));
    let ends = ends_of(notes(), fixed, lines, |notes, section| {
        section.with_footers(footer(notes, 3))
    });
    assert_eq!(ends[..3], [140.0; 3]);
}

#[test]
fn endnotes_below_the_body_end_above_the_footer_of_the_kind_their_page_has() {
    let lines = |notes: &Notes| notes.lines(Vec::new(), "E", 40).into();
    let kinds = |even: bool, make: &dyn Fn(HeaderFooterSet, Block) -> HeaderFooterSet| {
        let settings = DocumentSettings::default()
            .with_compat_mode(CompatMode::Word2013)
            .with_even_and_odd_headers(even);
        let notes = Notes::of(settings).continued(20.0, None);
        ends_of(notes, footed(20.0), lines, |notes, section| {
            let line = notes.lines(Vec::new(), "F", 1).into();
            section
                .with_title_page(true)
                .with_footers(make(HeaderFooterSet::default(), line))
        })[..4]
            .to_vec()
    };
    // Pages 2 and 4 are even; the first has no notes below its body.
    let even = kinds(true, &|set, line| set.with_even([line]));
    assert_eq!(even, [140.0, 160.0, 180.0, 160.0]);
    let odd = kinds(true, &|set, line| set.with_primary([line]));
    assert_eq!(odd, [140.0, 180.0, 160.0, 180.0]);
    let first = kinds(false, &|set, line| set.with_first([line]));
    assert_eq!(first, [140.0, 180.0, 180.0, 180.0]);
    let others = kinds(false, &|set, line| set.with_primary([line]));
    assert_eq!(others, [140.0, 160.0, 160.0, 160.0]);
}

#[test]
fn endnotes_below_the_body_end_above_what_floats_in_the_footer() {
    // A picture 10 pt high in a footer that starts at 180, by its place on the page: from 160
    // on, below the notes, over the bottom of the body, and in the body, whose text it is over
    // anyway; and one in the header, at 160. Turned by a quarter, the picture of 50 by 10
    // reaches 20 pt further up and down than its upright frame.
    let lines = |notes: &Notes| notes.lines(Vec::new(), "E", 40).into();
    let turned = |place: f64, header: bool, rotation: f64| {
        let notes = Notes::going_on_2013(20.0, None);
        ends_of(notes, footed(0.0), lines, |notes, section| {
            let place = (VerticalReference::Page, place);
            let picture = turned_picture(notes, place, Wrap::None, rotation);
            let with = notes.lines(vec![picture], "F", 1).into();
            let without = notes.lines(Vec::new(), "F", 1).into();
            let (above, below) = if header {
                (with, without)
            } else {
                (without, with)
            };
            section
                .with_headers(HeaderFooterSet::default().with_primary([above]))
                .with_footers(HeaderFooterSet::default().with_primary([below]))
        })[1]
    };
    let floating = |place: f64, header: bool| turned(place, header, 0.0);
    assert_eq!(floating(160.0, false), 160.0);
    assert_eq!(turned(180.0, false, 90.0), 160.0);
    assert_eq!(turned(180.0, false, 30.0), 180.0);
    assert_eq!(turned(125.0, false, 90.0), 140.0);
    assert_eq!(floating(180.0, false), 180.0);
    assert_eq!(floating(135.0, false), 140.0);
    assert_eq!(floating(130.0, false), 180.0);
    assert_eq!(floating(160.0, true), 180.0);
}

#[test]
fn endnotes_below_the_body_end_above_a_floating_table_of_the_footer() {
    // As above a floating picture of it: a table 20 pt high, placed on its page.
    let lines = |notes: &Notes| notes.lines(Vec::new(), "E", 40).into();
    let floating = |place: f64| {
        let notes = Notes::going_on_2013(20.0, None);
        ends_of(notes, footed(0.0), lines, |notes, section| {
            let position = TablePosition::default().with_vertical(
                VerticalAnchor::default()
                    .with_relative_to(VerticalReference::Page)
                    .with_placement(VerticalPlacement::Offset(Pt(place))),
            );
            let cell = Cell::default().with_blocks([notes.paragraph(Vec::new()).into()]);
            let table = Table::default()
                .with_props(TableProps::default().with_position(Some(position)))
                .with_grid([Pt(50.0)])
                .with_rows([Row::default().with_cells([cell])]);
            let line = notes.lines(Vec::new(), "F", 1);
            section
                .with_footers(HeaderFooterSet::default().with_primary([table.into(), line.into()]))
        })[1]
    };
    assert_eq!(floating(160.0), 160.0);
    assert_eq!(floating(135.0), 140.0);
    assert_eq!(floating(120.0), 180.0);
}

#[test]
fn tables_and_the_notice_of_endnotes_end_above_the_footer_too() {
    let row = |notes: &Notes| {
        let line = notes.lines(Vec::new(), "E", 1).into();
        Row::default().with_cells([Cell::default().with_blocks([line])])
    };
    let rows = |notes: &Notes| -> Block {
        Table::default()
            .with_grid([Pt(100.0)])
            .with_rows((0..40).map(|_| row(notes)))
            .into()
    };
    let lines = |notes: &Notes| -> Block { notes.lines(Vec::new(), "E", 40).into() };
    for (count, end) in [(0, 180.0), (1, 160.0)] {
        let footers = |notes: &mut Notes, section: Section| match count {
            0 => section,
            count => section.with_footers(footer(notes, count)),
        };
        let notes = Notes::going_on_2013(20.0, None);
        assert_eq!(ends_of(notes, footed(20.0), rows, footers)[1..4], [end; 3]);
        // The notice is the last on each of these pages: none is left out, which is reported.
        let notes = Notes::going_on_2013(20.0, Some(20.0));
        assert_eq!(ends_of(notes, footed(20.0), lines, footers)[1..4], [end; 3]);
    }
}

/// A picture of 50 by 10 pt, anchored `place.1` below the top of `place.0`.
fn picture(notes: &mut Notes, place: (VerticalReference, f64), wrap: Wrap) -> Inline {
    turned_picture(notes, place, wrap, 0.0)
}

/// [`picture`] turned by `rotation` degrees.
fn turned_picture(
    notes: &mut Notes,
    place: (VerticalReference, f64),
    wrap: Wrap,
    rotation: f64,
) -> Inline {
    let image = notes
        .document
        .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image).with_rotation(rotation)),
            Size::new(Pt(50.0), Pt(10.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default()
                .with_relative_to(place.0)
                .with_placement(VerticalPlacement::Offset(Pt(place.1))),
        )
        .with_wrap(wrap),
    )
}

#[test]
fn the_text_of_endnotes_below_the_body_goes_around_their_objects() {
    // In Word 2013 and later, the picture that the eighth line under the continuation
    // separator holds, 140 pt below the first and so below the bottom of the body, moves the
    // line's text 50 pt to the right.
    let mut notes = Notes::going_on_2013(0.0, None);
    let image = notes
        .document
        .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let picture = Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(20.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default().with_placement(VerticalPlacement::Offset(Pt(140.0))),
        )
        .with_wrap(Wrap::Square),
    );
    let text = notes.lines(Vec::new(), "E", 13);
    let mut inlines = text.inlines().to_vec();
    inlines.push(Inline::line_break(BreakClear::None, notes.text));
    inlines.push(picture);
    inlines.push(Inline::text("N", notes.text));
    let note = notes.paragraph(inlines).into();
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [note]));
    let block = notes.referencing(&[note]);
    notes.section(vec![block]);
    let (laid, _) = notes.laid();
    let last = laid.pages[1]
        .items
        .iter()
        .rev()
        .find_map(|item| match item {
            DisplayItem::Glyphs(run) => Some((run.origin.x.0, run.origin.y.0)),
            _ => None,
        });
    assert_eq!((laid.pages.len(), last), (2, Some((70.0, 196.0))));
}

#[test]
fn the_continuation_separator_of_endnotes_is_as_wide_as_the_body() {
    // In every mode, unlike that of footnotes, which is as long as the separator from Word
    // 2013 on.
    for notes in [Notes::going_on(0.0, None), Notes::going_on_2013(0.0, None)] {
        let content = vec![vec![notes.lines(Vec::new(), "E", 7).into()]];
        let mut notes = notes;
        let ids: Vec<NoteId> = content
            .into_iter()
            .map(|blocks| {
                notes
                    .document
                    .add_note(Note::new(NoteKind::Endnote, blocks))
            })
            .collect();
        let block = notes.referencing(&ids);
        notes.section(vec![block]);
        let (laid, _) = notes.laid();
        assert_eq!(widths(&laid), [vec![144.0], vec![260.0]]);
    }
}

/// The widths of the separators on each page.
fn widths(laid: &Paginated) -> Vec<Vec<f64>> {
    laid.pages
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
        .collect()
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
    assert_eq!(widths(&laid), [vec![], vec![144.0]]);
    assert_eq!(
        drawn(&laid.pages[1]),
        [at("---", 33.75), at("i", 52.5), at("E", 56.0)]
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
fn the_space_above_an_endnote_counts_in_whether_the_notice_needs_room() {
    // A note of six lines with 10 pt before it: the 120 pt under the separator hold its lines,
    // but not with that space, so the notice takes a line's room.
    let notes = Notes::going_on(0.0, Some(20.0));
    let spacing = exact().spacing().with_before(Pt(10.0));
    let note = notes
        .lines(Vec::new(), "E", 6)
        .with_props(exact().with_spacing(spacing));
    let (pages, overflows) = referenced(notes, vec![vec![note.into()]]);
    assert_eq!(overflows, [""; 0]);
    let top = vec![at("A", 36.0), at("---", 53.75)];
    assert_eq!(
        pages,
        [
            [top, run_of("E", 4, 86.0), vec![at("C", 166.0)]].concat(),
            [vec![at("---", 33.75)], run_of("E", 2, 56.0)].concat()
        ]
    );
}

#[test]
fn the_number_of_a_later_endnote_counts_in_whether_the_notice_needs_room() {
    // The second note fits one line but for its number, with which it takes two: with the five
    // lines of the first, one more than the page has, so the notice takes the last.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let first = notes.endnote("E", 5);
    let text = format!("{}EE", "EEE ".repeat(14));
    let words = Inline::text(text.as_str(), notes.text);
    let number = Inline::note_number(notes.mark);
    let second = notes.paragraph(vec![number, words]);
    let second = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [second.into()]));
    let block = notes.referencing(&[first, second]);
    notes.section(vec![block]);
    let pages = notes.pages();
    assert_eq!(pages[0].last(), Some(&at("C", 176.0)));
    assert_eq!(pages[1].last(), Some(&at("EE", 76.0)));
    // The words alone take one line.
    let notes = Notes::going_on(0.0, None);
    let words = notes.lines(Vec::new(), &text, 1).into();
    assert_eq!(referenced(notes, vec![vec![words]]).0[0].len(), 2 + 1);
}

#[test]
fn what_the_continuation_separator_and_notice_float_is_drawn() {
    // A picture in each, at the top of its paragraph: that of the notice above the 10 pt
    // before it, which are laid out under the notes. Their text does not go around them, which
    // is reported.
    let mut notes = Notes::going_on(0.0, None);
    let [separator, notice] = [0, 1].map(|_| {
        picture(
            &mut notes,
            (VerticalReference::Paragraph, 0.0),
            Wrap::Square,
        )
    });
    let separator = notes.paragraph(vec![separator, Inline::continuation_separator(notes.text)]);
    let spacing = exact().spacing().with_before(Pt(10.0));
    let notice = notes
        .lines(vec![notice], "C", 1)
        .with_props(exact().with_spacing(spacing));
    let separators = notes
        .document
        .note_separators(NoteKind::Endnote)
        .clone()
        .with_continuation_separator([separator.into()])
        .with_continuation_notice([notice.into()]);
    notes
        .document
        .set_note_separators(NoteKind::Endnote, separators);
    let note = notes.endnote("E", 8);
    let block = notes.referencing(&[note]);
    notes.section(vec![block]);
    let (laid, report) = notes.laid();
    let pictures = |page: &Page| -> Vec<f64> {
        let images = page.items.iter().filter_map(|item| match item {
            DisplayItem::Image(image) => Some(image.at.y.0),
            _ => None,
        });
        images.collect()
    };
    // Four lines of the note end at 140, and the notice's line starts at 150.
    assert_eq!(drawn(&laid.pages[0]).last(), Some(&at("C", 166.0)));
    assert_eq!(pictures(&laid.pages[0]), [140.0]);
    assert_eq!(pictures(&laid.pages[1]), [20.0]);
    let said = "text does not wrap around the floating objects of headers, footers and notes yet";
    let said = |entry: &&crate::report::ReportEntry| entry.message().starts_with(said);
    assert!(report.entries().iter().find(said).is_some());
}

#[test]
fn measuring_endnotes_for_the_notice_draws_nothing_of_the_leaders_a_document_may_have() {
    // A table with 80 tabs of 2,000 dots, measured for the notice and then drawn: twice as
    // many are more than the leaders of a document take together.
    let dots = renamed(with_period(minimal()), "Officewright Dots");
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let fine = RunStyle::default()
        .with_fonts(RunFonts::new("Officewright Dots"))
        .with_size(Pt(10.0))
        .with_scale(2);
    let fine = notes.document.add_run_style(fine);
    let mut inlines = Vec::new();
    for tab in 0..80 {
        if tab > 0 {
            inlines.push(Inline::line_break(BreakClear::None, fine));
        }
        inlines.push(Inline::tab(fine));
    }
    let stop = TabStop::default()
        .with_position(Pt(240.0))
        .with_kind(TabKind::Start)
        .with_leader(TabLeader::Dot);
    let lines = exact().spacing().with_line(LineSpacing::Exact(Pt(1.0)));
    let tabs = notes
        .paragraph(inlines)
        .with_props(exact().with_spacing(lines).with_tabs([stop]));
    let row = Row::default().with_cells([Cell::default().with_blocks([tabs.into()])]);
    let wide = Table::default().with_grid([Pt(260.0)]).with_rows([row]);
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [wide.into()]));
    let block = notes.referencing(&[note]);
    notes.section(vec![block]);
    let book = book(vec![minimal(), dots]);
    let mut fonts = Fonts::new(&book);
    let laid = paginate(&notes.document, &mut fonts, &mut Shaper::new(), 50).expect("pages");
    let leaders: Vec<usize> = laid
        .pages
        .iter()
        .flat_map(|page| &page.items)
        .filter_map(|item| match item {
            DisplayItem::Leader(leader) => leader.glyphs().map(|run| run.clusters.len()),
            _ => None,
        })
        .collect();
    assert_eq!(leaders.len(), 80);
    assert!(leaders.iter().sum::<usize>() > 1 << 17, "{leaders:?}");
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
    // lines of the endnote and the notice go between it and the text, also where footnotes
    // go beneath the text.
    for position in [NotePosition::PageBottom, NotePosition::BeneathText] {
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
        let footnotes = NoteProps::footnotes().with_position(position);
        notes.document.add_section(
            Section::new(setup())
                .with_footnotes(footnotes)
                .with_blocks([block]),
        );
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
            ],
            "{position:?}"
        );
    }
}

const LEFT_OUT: &str = "separators and continuation notices of endnotes are left out past 1048576 \
                        glyphs, characters, shapes and pieces on all pages together";

/// `text` in characters of 0.01 pt and lines of 1 pt.
fn tiny(notes: &mut Notes, text: String) -> Block {
    tiny_of(notes, |small| vec![Inline::text(text, small)])
}

/// What `inlines` makes of the style of such characters, in such lines.
fn tiny_of(notes: &mut Notes, inlines: impl FnOnce(RunStyleId) -> Vec<Inline>) -> Block {
    let small = notes.document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(0.01)),
    );
    let height = Spacing::default()
        .with_line(LineSpacing::Exact(Pt(1.0)))
        .with_before(Pt(0.0))
        .with_after(Pt(0.0));
    notes
        .paragraph(inlines(small))
        .with_props(exact().with_spacing(height))
        .into()
}

/// Notes with the separators that `make` gives a line of `count` [`tiny`] characters.
fn with_long(count: usize, make: impl FnOnce(Block) -> NoteSeparators) -> Notes {
    let mut notes = Notes::new();
    let long = tiny(&mut notes, "A".repeat(count));
    notes
        .document
        .set_note_separators(NoteKind::Endnote, make(long));
    notes
}

#[test]
fn long_continuation_separators_are_left_out_past_their_budget() {
    // One of 30,000 characters is laid out for each of two widths of pages and drawn 32
    // times within 2^20: the pages after the 32nd that notes go on to have none, which is
    // reported.
    let mut notes = with_long(30_000, |long| {
        NoteSeparators::default().with_continuation_separator([long])
    });
    let wide = PageSetup::new(PageSize::new(Pt(320.0), Pt(200.0))).with_margins(setup().margins());
    let endnotes = NoteProps::endnotes().with_position(NotePosition::SectionEnd);
    for (page, lines) in [(setup(), 7 * 10), (wide, 7 * 27)] {
        let note = notes.endnote("E", lines);
        let block = notes.referencing(&[note]);
        notes.document.add_section(
            Section::new(page)
                .with_endnotes(endnotes.clone())
                .with_blocks([block]),
        );
    }
    let (laid, report) = notes.laid();
    let pages: Vec<_> = laid.pages.iter().map(drawn).collect();
    let separated: Vec<usize> = (0..pages.len())
        .filter(|&page| pages[page].iter().any(|(text, _)| text.starts_with("AAA")))
        .collect();
    let second = pages
        .iter()
        .position(|page| page.contains(&at("Aii", 36.0)))
        .expect("the second section");
    let expected: Vec<usize> = (1..second).chain(second + 1..).take(32).collect();
    assert_eq!(separated, expected);
    assert!(pages.len() > expected[31] + 2);
    assert_eq!(pages[1].last(), Some(&at("E", 157.0)));
    assert_eq!(pages[expected[31] + 1], run_of("E", 8, 36.0));
    assert!(report.entries().iter().any(|e| e.message() == LEFT_OUT));
}

#[test]
fn a_continuation_notice_past_its_budget_keeps_no_room() {
    // One of 30,000 characters is laid out once and drawn 33 times within 2^20, under seven
    // lines; the pages after those hold eight lines.
    let notes = with_long(30_000, |long| {
        NoteSeparators::default().with_continuation_notice([long])
    });
    let contents = vec![vec![notes.lines(Vec::new(), "E", 7 * 34 + 8 * 2).into()]];
    let (pages, overflows) = referenced(notes, contents);
    let lines = |page: &[(String, f64)]| page.iter().filter(|(text, _)| text == "E").count();
    let noticed = |page: &[(String, f64)]| page.iter().any(|(text, _)| text.starts_with("AAA"));
    let drawn: Vec<usize> = (0..pages.len())
        .filter(|&page| noticed(&pages[page]))
        .collect();
    assert_eq!(drawn, (0..33).collect::<Vec<_>>());
    assert!(pages[1..33].iter().all(|page| lines(page) == 7));
    assert_eq!([33, 34].map(|page| lines(&pages[page])), [8, 8]);
    assert_eq!(overflows, [LEFT_OUT]);
}

#[test]
fn the_last_continuation_separator_that_fits_is_not_reported_as_left_out() {
    // One of 30,000 characters, laid out once and drawn 33 times, leaves less than it takes
    // once more: that is reported only where one more page needs it.
    let laid = |pages: usize| {
        let notes = with_long(30_000, |long| {
            NoteSeparators::default().with_continuation_separator([long])
        });
        let contents = vec![vec![notes.lines(Vec::new(), "E", 7 * pages).into()]];
        let (pages, overflows) = referenced(notes, contents);
        let separated = pages
            .iter()
            .filter(|page| page.iter().any(|(text, _)| text.starts_with("AAA")))
            .count();
        (pages.len(), separated, overflows)
    };
    assert_eq!(laid(34), (34, 33, Vec::new()));
    assert_eq!(laid(35), (35, 33, vec![LEFT_OUT.to_owned()]));
}

/// On how many of 40 pages the notes of the section that ends there are under the separator
/// of endnotes, whose line is drawn after what `above` puts above it, and whether the report
/// says that separators are left out.
fn sections_under_separators(above: impl FnOnce(&mut Notes) -> Vec<Block>) -> (usize, bool) {
    let mut notes = Notes::new();
    let mut separator = above(&mut notes);
    separator.push(notes.paragraph(vec![Inline::separator(notes.text)]).into());
    notes.document.set_note_separators(
        NoteKind::Endnote,
        NoteSeparators::default().with_separator(separator),
    );
    let endnotes = NoteProps::endnotes().with_position(NotePosition::SectionEnd);
    for _ in 0..40 {
        let note = notes.endnote("E", 1);
        let block = notes.referencing(&[note]);
        notes.document.add_section(
            Section::new(setup())
                .with_endnotes(endnotes.clone())
                .with_blocks([block]),
        );
    }
    let (laid, report) = notes.laid();
    assert_eq!(laid.pages.len(), 40);
    let under = laid
        .pages
        .iter()
        .filter(|page| drawn(page).iter().any(|(text, _)| text == "---"))
        .count();
    let left_out = report.entries().iter().any(|e| e.message() == LEFT_OUT);
    (under, left_out)
}

#[test]
fn a_separator_costs_each_section_its_labels_numbers_and_paragraphs() {
    // Each is within 2^20 in all 40 sections by its content, and is left out once those after
    // the first are past it by what the flow lays out: 1,000 labels of 31 characters that draw
    // nothing, also in a table; 1,000 page numbers, also in a text box, each counted as 64
    // characters; and 3,000 empty paragraphs, each as 18.
    let list = |notes: &mut Notes| labelled(&mut notes.document, &unseen(), (1_000, 0.01));
    let numbers = |notes: &mut Notes| {
        tiny_of(notes, |small| {
            let page = Inline::Field(Field::new(FieldKind::Page, small));
            vec![page; 1_000]
        })
    };
    assert_eq!(sections_under_separators(list), (21, true));
    let table = |notes: &mut Notes| {
        let cell = Cell::default().with_blocks(list(notes));
        let row = Row::default().with_cells([cell]);
        vec![
            Table::default()
                .with_grid([Pt(100.0)])
                .with_rows([row])
                .into(),
        ]
    };
    assert_eq!(sections_under_separators(table), (21, true));
    assert_eq!(
        sections_under_separators(|notes| vec![numbers(notes)]),
        (17, true)
    );
    let boxed = |notes: &mut Notes| {
        let numbers = numbers(notes);
        let shape = ObjectContent::TextBox(Box::new(TextBox::default().with_blocks([numbers])));
        let size = Size::new(Pt(100.0), Pt(10.0));
        let shown = Inline::Object(InlineObject::new(shape, size));
        vec![notes.paragraph(vec![shown]).into()]
    };
    assert_eq!(sections_under_separators(boxed), (17, true));
    assert_eq!(
        sections_under_separators(|notes| empties(notes.text, (3_000, 0.01))),
        (19, true)
    );
    // Those of an ordinary separator are far below.
    assert_eq!(
        sections_under_separators(|notes| empties(notes.text, (3, 0.01))),
        (40, false)
    );
}

#[test]
fn list_labels_count_in_the_continuation_separator_of_endnotes() {
    // 1,000 empty items with labels of 31 characters that draw nothing: laid out once and
    // repeated within 2^20 on fewer than 34 of the 40 pages that the note goes on to, as a
    // footnote's.
    let mut notes = Notes::new();
    let items = labelled(&mut notes.document, &unseen(), (1_000, 0.01));
    let separators = NoteSeparators::default().with_continuation_separator(items);
    notes
        .document
        .set_note_separators(NoteKind::Endnote, separators);
    let contents = vec![vec![notes.lines(Vec::new(), "E", 8 * 41).into()]];
    let (_, overflows) = referenced(notes, contents);
    assert_eq!(overflows, [LEFT_OUT]);
}

#[test]
fn a_continuation_notice_too_long_for_any_page_leaves_the_continuation_separators() {
    // The notice costs more than all may take: it is left out, and nothing else is.
    let mut notes = Notes::going_on(0.0, None);
    let separators = notes.document.note_separators(NoteKind::Endnote).clone();
    let long = notes.paragraph(vec![Inline::text("A".repeat(1 << 20), notes.text)]);
    notes.document.set_note_separators(
        NoteKind::Endnote,
        separators.with_continuation_notice([long.into()]),
    );
    let contents = vec![vec![notes.lines(Vec::new(), "E", 6 + 7 + 7).into()]];
    let (pages, overflows) = referenced(notes, contents);
    let continued = [vec![at("---", 33.75)], run_of("E", 7, 56.0)].concat();
    assert_eq!(pages[1..], [continued.clone(), continued]);
    assert_eq!(overflows, [LEFT_OUT]);
}

/// `notes` with a footnote under a separator of `bytes` bytes, and a block that references
/// it: in [`tiny`] characters of four bytes, so that few of them cost much.
fn with_footnote(notes: &mut Notes, bytes: usize) -> Block {
    let long = tiny(notes, "\u{10000}".repeat(bytes / 4));
    notes.document.set_note_separators(
        NoteKind::Footnote,
        NoteSeparators::default().with_separator([long]),
    );
    let content = notes.lines(Vec::new(), "F", 1).into();
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Footnote, [content]));
    let inlines = vec![
        Inline::text("A", notes.text),
        Inline::note_reference(note, true, notes.text),
    ];
    notes.paragraph(inlines).into()
}

/// The pages of `notes` that draw text starting with `text`, and what the report says is
/// left out.
fn separated(notes: &Notes, text: &str) -> (Vec<usize>, Vec<String>) {
    let (laid, report) = notes.laid();
    let pages = laid.pages.iter().map(drawn).enumerate();
    let with_text = pages
        .filter(|(_, page)| page.iter().any(|(drawn, _)| drawn.starts_with(text)))
        .map(|(page, _)| page)
        .collect();
    let overflows = report
        .entries()
        .iter()
        .filter(|entry| entry.kind() == ReportKind::Overflow)
        .map(|entry| entry.message().to_owned())
        .collect();
    (with_text, overflows)
}

#[test]
fn separators_of_footnotes_leave_less_for_those_of_endnotes() {
    // A continuation separator of endnotes of 100,000 characters, laid out once and drawn on
    // the second page, takes less than 2^20, but more than what laying out one of footnotes of
    // 900,000 bytes leaves.
    let laid = |bytes: usize| {
        let mut notes = with_long(100_000, |long| {
            NoteSeparators::default().with_continuation_separator([long])
        });
        let footnote = with_footnote(&mut notes, bytes);
        let note = notes.endnote("E", 9);
        let endnotes = notes.referencing(&[note]);
        notes.section(vec![footnote, endnotes]);
        separated(&notes, "AAA")
    };
    assert_eq!(laid(4), (vec![1], Vec::new()));
    let (pages, overflows) = laid(900_000);
    assert_eq!(pages, [0; 0]);
    assert!(overflows.iter().any(|message| message == LEFT_OUT));
}

#[test]
fn a_continuation_separator_that_draws_more_than_is_left_moves_no_endnotes() {
    // One of a letter and 45,000 page numbers in words is laid out within what laying out a
    // separator of footnotes of 900,000 bytes leaves of 2^20, but draws 135,000 letters, which
    // is more: the page the notes go on to starts with them, at the top of its body.
    let mut notes = Notes::new();
    let long = tiny_of(&mut notes, |small| {
        let words =
            Field::new(FieldKind::Page, small).with_format(Some(NumberFormat::CardinalText));
        let mut inlines = vec![Inline::text("B", small)];
        inlines.extend(std::iter::repeat_n(Inline::Field(words), 45_000));
        inlines
    });
    notes.document.set_note_separators(
        NoteKind::Endnote,
        NoteSeparators::default().with_continuation_separator([long]),
    );
    let footnote = with_footnote(&mut notes, 900_000);
    let end = notes.lines(Vec::new(), "E", 9).into();
    let end = notes.document.add_note(Note::new(NoteKind::Endnote, [end]));
    let reference = Inline::note_reference(end, true, notes.text);
    let block = notes.paragraph(vec![reference]).into();
    notes.section(vec![footnote, block]);
    let (laid, report) = notes.laid();
    assert_eq!(drawn(&laid.pages[1])[0], at("E", 36.0));
    assert!(report.entries().iter().any(|e| e.message() == LEFT_OUT));
}

#[test]
fn separators_of_endnotes_in_sections_leave_less_for_those_of_footnotes() {
    // One of footnotes of 200,000 bytes, laid out and drawn once, takes what the separators
    // of endnotes in two sections after the first, of 300,000 characters each, leave of
    // 2^20, but not what those in three do.
    let laid = |sections: usize| {
        let mut notes = Notes::new();
        let long = tiny(&mut notes, "\u{10001}".repeat(75_000));
        notes.document.set_note_separators(
            NoteKind::Endnote,
            NoteSeparators::default().with_separator([long]),
        );
        let mut blocks = vec![with_footnote(&mut notes, 200_000)];
        for _ in 0..sections {
            let note = notes.endnote("E", 1);
            blocks.push(notes.referencing(&[note]));
            notes.ending(
                std::mem::take(&mut blocks),
                SectionStart::NextPage,
                NotePosition::SectionEnd,
            );
        }
        separated(&notes, "\u{10000}")
    };
    assert_eq!(laid(3), (vec![0], Vec::new()));
    let left_out = LEFT_OUT.replace("endnotes", "footnotes");
    assert_eq!(laid(4), (Vec::new(), vec![left_out]));
}

#[test]
fn long_separators_of_many_sections_are_left_out_past_their_budget() {
    // One of 300,000 characters goes above the notes of the first section and, within 2^20,
    // of three more: those of the sections after them have none, which is reported.
    let mut notes = with_long(300_000, |long| {
        NoteSeparators::default().with_separator([long])
    });
    for _ in 0..6 {
        let note = notes.endnote("E", 1);
        let block = notes.referencing(&[note]);
        notes.ending(
            vec![block],
            SectionStart::NextPage,
            NotePosition::SectionEnd,
        );
    }
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let (flow, _) = flow(&notes.document, &mut fonts).expect("the flow");
    let sections = |separator: bool| -> Vec<usize> {
        flow.iter()
            .filter(|part| part.endnote.is_some())
            .filter(|part| (part.endnote == Some(Endnote::Separator)) == separator)
            .map(|part| part.section)
            .collect()
    };
    assert_eq!(sections(true), [0, 1, 2, 3]);
    assert_eq!(sections(false), [0, 1, 2, 3, 4, 5]);
    let report = fonts.into_report();
    assert!(report.entries().iter().any(|e| e.message() == LEFT_OUT));
}

#[test]
fn endnotes_at_the_end_of_sections_follow_the_text_of_theirs() {
    // As `E-endnote-section-end` lays them out: the notes of each section under a separator
    // of their own after its last line, the text of the second section, continuous, right
    // under those of the first, and the third on a page of its own.
    let mut notes = Notes::new();
    let [first, second, third, last] = [(); 4].map(|()| notes.endnote("E", 1));
    for (ids, start) in [
        (vec![first, second], SectionStart::NextPage),
        (vec![third], SectionStart::Continuous),
        (vec![last], SectionStart::NextPage),
    ] {
        let block = notes.referencing(&ids);
        notes.ending(vec![block], start, NotePosition::SectionEnd);
    }
    assert_eq!(
        notes.pages(),
        [
            vec![
                at("Ai", 36.0),
                at("ii", 36.0),
                at("---", 53.75),
                at("i", 72.5),
                at("E", 76.0),
                at("ii", 92.5),
                at("E", 96.0),
                at("Aiii", 116.0),
                at("---", 133.75),
                at("iii", 152.5),
                at("E", 156.0),
            ],
            vec![
                at("Aiv", 36.0),
                at("---", 53.75),
                at("iv", 72.5),
                at("E", 76.0)
            ]
        ]
    );
}

#[test]
fn a_section_takes_no_part_in_the_endnotes_of_the_one_before() {
    // The notes of the first section fill all but one line of the page, so that those of the
    // second, whose text takes it, start on the next page, anew; and the last section, with
    // no text and no notes, starts a page with nothing on it.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let first = notes.endnote("E", 5);
    let second = notes.endnote("E", 1);
    let block = notes.referencing(&[first]);
    notes.ending(
        vec![block],
        SectionStart::NextPage,
        NotePosition::SectionEnd,
    );
    let block = notes.referencing(&[second]);
    notes.ending(
        vec![block],
        SectionStart::Continuous,
        NotePosition::SectionEnd,
    );
    notes.ending(Vec::new(), SectionStart::NextPage, NotePosition::SectionEnd);
    let (laid, _) = notes.laid();
    let pages: Vec<_> = laid.pages.iter().map(drawn).collect();
    assert_eq!(pages.len(), 3);
    assert_eq!(
        pages[0][3..],
        [run_of("E", 5, 76.0), vec![at("Aii", 176.0)]].concat()
    );
    assert_eq!(pages[1], [at("---", 33.75), at("ii", 52.5), at("E", 56.0)]);
    assert_eq!(pages[2], []);
    let width = laid.pages[1].items.iter().find_map(|item| match item {
        DisplayItem::Line(line) => Some(line.to.x.0 - line.from.x.0),
        _ => None,
    });
    assert_eq!(width, Some(144.0));
}

#[test]
fn the_notice_of_a_section_s_endnotes_is_settled_for_them_alone() {
    // Two sections on a page: the notes of the first fit there whole, and those of the
    // second go on, which takes the notice's line from them.
    let mut notes = Notes::going_on(0.0, Some(20.0));
    let first = notes.endnote("E", 1);
    let second = notes.endnote("N", 4);
    let block = notes.referencing(&[first]);
    notes.ending(
        vec![block],
        SectionStart::NextPage,
        NotePosition::SectionEnd,
    );
    let block = notes.referencing(&[second]);
    notes.ending(
        vec![block],
        SectionStart::Continuous,
        NotePosition::SectionEnd,
    );
    let pages = notes.pages();
    assert_eq!(
        pages[0][4..],
        [
            at("Aii", 96.0),
            at("---", 113.75),
            at("ii", 132.5),
            at("N", 136.0),
            at("N", 156.0),
            at("C", 176.0)
        ]
    );
    assert_eq!(
        pages[1],
        [vec![at("---", 33.75)], run_of("N", 2, 56.0)].concat()
    );
}

#[test]
fn endnotes_for_the_end_of_the_document_wait_for_it() {
    // A section whose notes go to the end of the document, then one with its own at its end:
    // those of the last come first, and then those that waited, under another separator.
    let mut notes = Notes::new();
    let [waiting, own] = ["E", "N"].map(|text| notes.endnote(text, 1));
    let block = notes.referencing(&[waiting]);
    notes.ending(
        vec![block],
        SectionStart::NextPage,
        NotePosition::DocumentEnd,
    );
    let block = notes.referencing(&[own]);
    notes.ending(
        vec![block],
        SectionStart::Continuous,
        NotePosition::SectionEnd,
    );
    assert_eq!(
        notes.pages(),
        [[
            at("Ai", 36.0),
            at("Aii", 56.0),
            at("---", 73.75),
            at("ii", 92.5),
            at("N", 96.0),
            at("---", 113.75),
            at("i", 132.5),
            at("E", 136.0)
        ]]
    );
}

#[test]
fn what_an_endnote_holds_is_laid_out_as_in_the_body() {
    // A note of a bordered paragraph beside a picture and of a table: the borders are drawn,
    // the text goes beside the picture and the cell's text under both, and the report names
    // nothing left out.
    let mut notes = Notes::new();
    let image = notes
        .document
        .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let picture = Inline::anchored(
        AnchoredObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(50.0), Pt(20.0)),
            HorizontalAnchor::default(),
            VerticalAnchor::default(),
        )
        .with_wrap(Wrap::Square),
    );
    let red = Color::rgb(255, 0, 0);
    let border = Border::default()
        .with_style(BorderStyle::Single)
        .with_width(Pt(0.5))
        .with_color(ColorValue::Rgb(red));
    let bordered = notes
        .lines(vec![picture], "E", 1)
        .with_props(exact().with_borders(ParagraphBorders::default().with_bottom(Some(border))));
    let cell = table(notes.lines(Vec::new(), "N", 1).into());
    let note = notes
        .document
        .add_note(Note::new(NoteKind::Endnote, [bordered.into(), cell]));
    let block = notes.referencing(&[note]);
    notes.section(vec![block]);
    let (laid, report) = notes.laid();
    let page = &laid.pages[0];
    let left = page.items.iter().find_map(|item| match item {
        DisplayItem::Glyphs(run) if run.clusters.iter().any(|c| c.text == "E") => {
            Some((run.origin.x.0, run.origin.y.0))
        }
        _ => None,
    });
    assert_eq!(left, Some((70.0, 76.0)));
    let drawn = drawn(page);
    assert!(
        drawn.iter().any(|(text, y)| text == "N" && *y > 96.0),
        "{drawn:?}"
    );
    let red_rects = page
        .items
        .iter()
        .filter(|item| matches!(item, DisplayItem::Rect { color, .. } if *color == red))
        .count();
    assert_eq!(red_rects, 1);
    assert!(
        !report
            .entries()
            .iter()
            .any(|entry| entry.kind() == ReportKind::FeatureUnsupported),
        "{report:?}"
    );
}

/// Two columns of 120, 20 apart.
fn two() -> Columns {
    Columns::default().with_count(2).with_spacing(Pt(20.0))
}

/// The widths of the areas of each page of `notes`, and of what the report says of sections
/// laid out in one column, the place and which it is.
fn columned(notes: &Notes) -> (Vec<Vec<f64>>, Vec<(String, &'static str)>) {
    let (laid, report) = notes.laid();
    let widths = |page: &Page| page.areas.iter().map(|area| area.body.width.0).collect();
    let said = |message: &str| match message {
        "text in columns that endnotes follow is laid out in one column, as are the endnotes" => {
            Some("endnotes")
        }
        "text in columns that a continuous section break joins to another section is laid out in \
         one column" => Some("joined"),
        _ => None,
    };
    let entries = report.entries().iter();
    (
        laid.pages.iter().map(widths).collect(),
        entries
            .filter_map(|entry| Some((entry.location().to_string(), said(entry.message())?)))
            .collect(),
    )
}

#[test]
fn a_section_in_columns_with_endnotes_under_its_text_is_laid_out_in_one() {
    // Three sections in two columns, each of a line, a column break and a line, where the
    // first `referencing` reference an endnote each. A document's report has each entry once,
    // at the first section it is about.
    let case = |position: NotePosition, referencing: usize, start: SectionStart| {
        let mut notes = Notes::new();
        for section in 0..3 {
            let mut inlines = vec![Inline::text("A", notes.text)];
            if section < referencing {
                let note = notes.endnote("E", 1);
                inlines.push(Inline::note_reference(note, false, notes.text));
            }
            inlines.push(Inline::column_break(notes.text));
            inlines.push(Inline::text("A", notes.text));
            let block = notes.paragraph(inlines).into();
            let section = Section::new(setup())
                .with_start(start)
                .with_columns(two())
                .with_endnotes(NoteProps::endnotes().with_position(position))
                .with_blocks([block]);
            notes.document.add_section(section);
        }
        columned(&notes)
    };
    let (columns, one) = (vec![120.0, 120.0], vec![260.0]);
    let entry = |section: usize, what: &'static str| (format!("sections[{section}]"), what);
    let page = SectionStart::NextPage;
    // Without endnotes, all of them are in columns; with them at the end of the document, all
    // but the last, whose column break starts a page then.
    let (pages, said) = case(NotePosition::DocumentEnd, 0, page);
    assert_eq!(pages, vec![columns.clone(); 3]);
    assert_eq!(said, []);
    let (pages, said) = case(NotePosition::DocumentEnd, 2, page);
    assert_eq!(
        pages,
        [columns.clone(), columns.clone(), one.clone(), one.clone()]
    );
    assert_eq!(said, [entry(2, "endnotes")]);
    // At the end of their sections, those that reference them.
    let (pages, said) = case(NotePosition::SectionEnd, 2, page);
    assert_eq!(pages, [vec![one.clone(); 4], vec![columns]].concat());
    assert_eq!(said, [entry(0, "endnotes")]);
    // What a continuous section break joins is reported besides: the second section goes on
    // below the first, and the third below the second.
    let (pages, said) = case(NotePosition::SectionEnd, 2, SectionStart::Continuous);
    assert_eq!(pages, vec![one; 4]);
    assert_eq!(said, [entry(0, "endnotes"), entry(1, "joined")]);
}

#[test]
fn endnotes_between_sections_in_columns_lose_no_line_and_end_above_the_footer() {
    // Ten lines in two columns, a line with an endnote of 40, each of another length, and ten
    // lines in columns again; pages of `footed`, whose body holds six lines, with a footer
    // from 160 on. The endnote's section has a column or two, its note at its end; or it is
    // the last, its note at the end of the document.
    let case = |columns: Columns, last: bool, notice: Option<f64>| {
        let mut notes = Notes::going_on_2013(20.0, notice);
        let mut inlines = vec![Inline::note_number(notes.mark)];
        for line in 1..=40 {
            if line > 1 {
                inlines.push(Inline::line_break(BreakClear::None, notes.text));
            }
            inlines.push(Inline::text("E".repeat(line), notes.text));
        }
        let content = notes.paragraph(inlines).into();
        let note = notes
            .document
            .add_note(Note::new(NoteKind::Endnote, [content]));
        let position = if last {
            NotePosition::DocumentEnd
        } else {
            NotePosition::SectionEnd
        };
        let around: Block = notes.lines(Vec::new(), "A", 10).into();
        let noted = notes.referencing(&[note]);
        let mut sections = vec![(two(), around.clone()), (columns, noted)];
        if !last {
            sections.push((two(), around));
        }
        for (columns, block) in sections {
            let section = Section::new(setup().with_margins(footed(20.0)))
                .with_columns(columns)
                .with_endnotes(NoteProps::endnotes().with_position(position))
                .with_footers(footer(&notes, 1))
                .with_blocks([block]);
            notes.document.add_section(section);
        }
        #[cfg(feature = "fuzzing")]
        crate::fuzzing::check_pages(&book(vec![minimal()]), &notes.document, 50)
            .expect("pages as they should be");
        let (laid, _) = notes.laid();
        laid.pages
    };
    for notice in [None, Some(20.0)] {
        for (last, columns) in [
            (false, Columns::default()),
            (false, two()),
            (true, Columns::default()),
            (true, two()),
        ] {
            let pages = case(columns, last, notice);
            let (before, rest) = pages.split_at(1);
            let (noted, after) = rest.split_at(rest.len() - usize::from(!last));
            for page in before.iter().chain(after) {
                assert_eq!(page.areas.len(), 2);
                assert!(
                    drawn(page)
                        .iter()
                        .all(|(text, _)| text == "A" || text == "F")
                );
            }
            assert!(noted.len() > 5, "{}", noted.len());
            let mut lines = Vec::new();
            for (number, page) in noted.iter().enumerate() {
                let drawn = drawn(page);
                let count = |what: &str| drawn.iter().filter(|(text, _)| text == what).count();
                assert_eq!((page.areas.len(), count("---"), count("F")), (1, 1, 1));
                let goes_on = notice.is_some() && number + 1 < noted.len();
                assert_eq!(count("C"), usize::from(goes_on));
                for (text, y) in drawn {
                    assert!(text == "F" || y + 4.0 <= 160.0, "{text} at {y}");
                    if text.starts_with('E') {
                        lines.push(text.len());
                    }
                }
            }
            assert_eq!(lines, (1..=40).collect::<Vec<_>>());
        }
    }
}

/// Where a floating table is: `x` and `y` from the page's left and top edges.
fn on_page(x: f64, y: f64) -> TablePosition {
    table_at((HorizontalReference::Page, x), (VerticalReference::Page, y))
}

/// `x` from the left margin and `y` from the top of the paragraph after the table.
fn from_text(x: f64, y: f64) -> TablePosition {
    table_at(
        (HorizontalReference::Column, x),
        (VerticalReference::Paragraph, y),
    )
}

fn table_at(across: (HorizontalReference, f64), down: (VerticalReference, f64)) -> TablePosition {
    TablePosition::default()
        .with_horizontal(
            HorizontalAnchor::default()
                .with_relative_to(across.0)
                .with_placement(HorizontalPlacement::Offset(Pt(across.1))),
        )
        .with_vertical(
            VerticalAnchor::default()
                .with_relative_to(down.0)
                .with_placement(VerticalPlacement::Offset(Pt(down.1))),
        )
}

impl Notes {
    /// A shaded table `width` wide of `rows` rows of 30 pt that hold `T`, at `position`.
    fn floating(&self, (rows, width): (usize, f64), position: TablePosition) -> Block {
        let row = || {
            let text = self.paragraph(vec![Inline::text("T", self.text)]);
            Row::default()
                .with_height(RowHeight::Exact(Pt(30.0)))
                .with_cells([Cell::default().with_blocks([text.into()])])
        };
        let shade = Shading::default().with_fill(ColorValue::Rgb(Color::rgb(1, 2, 3)));
        Table::default()
            .with_props(
                TableProps::default()
                    .with_layout(TableLayout::Fixed)
                    .with_shading(Some(shade))
                    .with_position(Some(position)),
            )
            .with_grid([Pt(width)])
            .with_rows((0..rows).map(|_| row()))
            .into()
    }

    /// An endnote of `blocks`, and the text that references it.
    fn holding(&mut self, blocks: Vec<Block>) -> Block {
        let note = Note::new(NoteKind::Endnote, blocks);
        let note = self.document.add_note(note);
        self.referencing(&[note])
    }

    /// `count` lines of `text`.
    fn text(&self, text: &str, count: usize) -> Block {
        self.lines(Vec::new(), text, count).into()
    }

    /// The pages, each with what it shows where: a separator's line, from its start to its
    /// end across, the rows of tables, by their left and top, and the text but that of the
    /// tables; and what is reported but for missing glyphs, each with its location.
    fn shown(&self) -> (Vec<String>, Vec<(String, String)>) {
        let (laid, report) = self.laid();
        let page = |page: &Page| {
            let items = page.items.iter().filter_map(|item| match item {
                DisplayItem::Line(line) => Some(format!(
                    "--- {}-{} {}",
                    line.from.x.0, line.to.x.0, line.from.y.0
                )),
                DisplayItem::Rect { at, .. } => Some(format!("[{} {}]", at.x.0, at.y.0)),
                DisplayItem::Glyphs(run) => {
                    let text: String = run.clusters.iter().map(|c| c.text.as_str()).collect();
                    (text != "T").then(|| format!("{text} {} {}", run.origin.x.0, run.origin.y.0))
                }
                _ => None,
            });
            items.collect::<Vec<_>>().join(", ")
        };
        let report = report
            .entries()
            .iter()
            .filter(|entry| entry.kind() != ReportKind::GlyphMissing)
            .map(|entry| (entry.location().to_string(), entry.message().to_owned()))
            .collect();
        (laid.pages.iter().map(page).collect(), report)
    }
}

const IN_THE_TEXT: &str = "floating tables are laid out in the text where they are anchored";
const OVER_OBJECTS: &str = "the continuation separator and notice of endnotes do not go around \
                            floating objects and tables yet: they run over or under them";

/// One entry of a report.
fn entry(location: &str, message: &str) -> Vec<(String, String)> {
    vec![(location.to_owned(), message.to_owned())]
}

#[test]
fn a_table_of_an_endnote_is_laid_out_in_the_text_whatever_its_position() {
    // Word ignores the position (MS-OI29500 §17.4.57(b)), so that nothing is reported. Blocks
    // of a note under the text and its separator, from 60 down: `E` a line, `T` a table 30
    // high with a position across and down, which it does not take, and a second note `F`.
    for (blocks, page) in [
        ("TEE", "[20 60], E 20 106, E 20 126, F 20 146"),
        ("ETE", "E 20 76, [20 80], E 20 126, F 20 146"),
        ("ET", "E 20 76, [20 80], F 20 126"),
        ("T", "[20 60], F 20 106"),
    ] {
        let mut notes = Notes::going_on_2013(0.0, None);
        let content: Vec<Block> = blocks
            .chars()
            .map(|block| match block {
                'T' => notes.floating((1, 60.0), from_text(100.0, 40.0)),
                _ => notes.text("E", 1),
            })
            .collect();
        let first = Note::new(NoteKind::Endnote, content);
        let second = Note::new(NoteKind::Endnote, [notes.text("F", 1)]);
        let both = [first, second].map(|note| notes.document.add_note(note));
        let text = notes.referencing(&both);
        notes.section(vec![text]);
        let (pages, report) = notes.shown();
        let page = format!("Ai 20 36, ii 31 36, --- 20-164 53.75, {page}");
        assert_eq!((pages, report), (vec![page], vec![]), "{blocks}");
    }
}

#[test]
fn endnotes_and_their_separator_go_around_a_table_of_the_text_s_last_paragraph() {
    // The table is 60 wide and 60 high, down to 80: the separator, under the text, and the
    // note's first line stand beside it, the second below it. A separator too long for the
    // 100 pt on either side of a table in the middle is as long as they are.
    for (position, beside) in [
        (from_text(0.0, 0.0), "Ai 80 36, --- 80-224 53.75, E 80 76"),
        (from_text(200.0, 0.0), "Ai 20 36, --- 20-164 53.75, E 20 76"),
        (from_text(100.0, 0.0), "Ai 20 36, --- 20-120 53.75, E 20 76"),
    ] {
        let mut notes = Notes::going_on_2013(0.0, None);
        let content = notes.text("E", 2);
        let text = notes.holding(vec![content]);
        let table = notes.floating((2, 60.0), position);
        notes.section(vec![table, text]);
        let (pages, report) = notes.shown();
        let x = 20.0 + position_offset(&position);
        let page = format!("[{x} 20], [{x} 50], {beside}, E 20 96");
        assert_eq!((pages, report), (vec![page], vec![]));
    }
}

/// How far `position` is across from where it is measured from.
fn position_offset(position: &TablePosition) -> f64 {
    match position.horizontal().placement() {
        HorizontalPlacement::Offset(offset) => offset.0,
        HorizontalPlacement::Align(_) => 0.0,
    }
}

#[test]
fn what_continues_endnotes_over_a_floating_table_is_reported() {
    // The table is placed on the page over the notice at the foot of the first page: anchored
    // to the text that references the notes, or in the page's header.
    let lay = |y: f64, in_header: bool| {
        let mut notes = Notes::going_on(0.0, Some(20.0));
        let table = notes.floating((1, 60.0), on_page(205.4, y));
        let content = vec![notes.text("E", 2), notes.text("G", 7)];
        let mut section = Section::new(setup());
        let mut blocks = Vec::new();
        if in_header {
            let header = vec![table, notes.paragraph(Vec::new()).into()];
            section = section.with_headers(HeaderFooterSet::default().with_primary(header));
        } else {
            blocks.push(table);
        }
        blocks.push(notes.holding(content));
        notes.document.add_section(section.with_blocks(blocks));
        let (pages, report) = notes.shown();
        let messages: Vec<String> = report.into_iter().map(|(_, message)| message).collect();
        let on = pages.iter().position(|page| page.contains('['));
        (on, messages)
    };
    assert_eq!(lay(165.0, false), (Some(0), vec![OVER_OBJECTS.to_owned()]));
    assert!(lay(165.0, true).1.contains(&OVER_OBJECTS.to_owned()));
    // Beside it.
    assert_eq!(lay(120.0, false), (Some(0), vec![]));
}

#[test]
fn floating_tables_at_the_end_of_a_section_s_text_and_notes_stay_with_them() {
    // The table that ends the text of the first section has no paragraph of it after it, though
    // the separator follows; the one that starts the next section floats beside its first line,
    // under the last note of the first.
    let mut notes = Notes::going_on_2013(0.0, None);
    let first = notes.text("E", 1);
    let text = notes.holding(vec![first]);
    let last = notes.floating((1, 60.0), from_text(100.0, 0.0));
    notes.ending(
        vec![text, last],
        SectionStart::NextPage,
        NotePosition::SectionEnd,
    );
    let second = notes.text("F", 1);
    let text = notes.holding(vec![second]);
    let next = notes.floating((1, 60.0), from_text(0.0, 0.0));
    notes.ending(
        vec![next, text],
        SectionStart::Continuous,
        NotePosition::SectionEnd,
    );
    let (pages, report) = notes.shown();
    assert_eq!(
        pages,
        [
            "Ai 20 36, [20 40], --- 20-164 83.75, E 20 106, [20 110], Aii 80 126, \
             --- 80-224 143.75, F 20 166"
        ]
    );
    assert_eq!(report, entry("sections[0].blocks[1]", IN_THE_TEXT));
}
