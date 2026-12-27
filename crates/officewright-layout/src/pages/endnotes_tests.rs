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
        let laid = paginate(&self.document, &mut fonts, &mut Shaper::new(), 20).expect("pages");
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
