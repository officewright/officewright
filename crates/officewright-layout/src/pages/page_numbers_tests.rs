//! The numbers of pages in what goes on to a page (`pages::page_numbers`): pages of 300 by
//! 200 pt with margins of 20, whose body holds eight exact lines of 20 pt of the test font at
//! 10 pt, and notes without a separator.

use std::ops::Range;
use std::sync::Arc;

use officewright_core::{PageSize, Pt};

use super::columns_tests::{
    document, exact, lay_unchecked, paragraph, referencing, setup, texts, wide, words,
};
use super::float_column_tests::Numbers;
use super::page_numbers::MAX_NUMBERED;
use super::tests::{labelled, unseen};
use super::{
    MAX_FRAME_DRAWN, MAX_FRAME_LAID, MAX_WRAP_LAID, NoteNumbers, Page, Paginated,
    paginate_wrapping, tables,
};
use crate::display::DisplayItem;
use crate::fonts::Fonts;
use crate::ir::{
    Alignment, AnchoredObject, Block, BreakClear, Cell, Columns, Document, Field, FieldKind,
    HeaderFooterSet, HorizontalAnchor, HorizontalPlacement, HorizontalReference, Inline,
    InlineObject, Insets, Ligatures, LineSpacing, Margins, Note, NoteKind, NoteSeparators,
    NumberFormat, ObjectContent, PageNumbering, PageSetup, Paragraph, ParagraphProps, Row,
    RunFonts, RunStyle, RunStyleId, Section, Size, Spacing, Table, TableLayout, TableProps,
    TextBox, TextBoxFit, VerticalAnchor, VerticalPlacement, VerticalReference,
};
use crate::itemize::{FieldValues, PageNumber};
use crate::lines::{Line, PieceKind};
use crate::numbers::{Words, Written, written};
use crate::paragraph::{ParagraphLayout, lay_out_rest, lay_out_with};
use crate::report::Location;
use crate::shape::Shaper;
use crate::testing::{book, minimal, with_kerned_space, with_ligature_of_two};

const KEPT: &str = "footnotes that go on to other pages are laid out again for the numbers";

/// A field of `kind`.
fn field_of(kind: FieldKind, style: RunStyleId) -> Inline {
    Inline::Field(Field::new(kind, style))
}

/// A `PAGE` field, in the format of its page's section.
fn page_field(style: RunStyleId) -> Inline {
    field_of(FieldKind::Page, style)
}

/// `count` words, each with its place in the text so that none can be lost or come twice
/// unseen, and a `PAGE` field in brackets after every `every`th.
fn counted(style: RunStyleId, first: usize, count: usize, every: usize) -> Vec<Inline> {
    let mut inlines = Vec::new();
    for word in first..first + count {
        inlines.push(Inline::text(format!("w{word} "), style));
        if (word + 1) % every == 0 {
            inlines.extend([
                Inline::text("[", style),
                page_field(style),
                Inline::text("] ", style),
            ]);
        }
    }
    inlines
}

/// A document of one section of the pages numbered from `start` on in `format`, in which a
/// line references a note of the blocks `make` gives.
fn noted(
    (start, format): (u32, NumberFormat),
    columns: Columns,
    make: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> Document {
    document(|style, document| {
        let note = document.add_note(Note::new(NoteKind::Footnote, make(style)));
        let numbers = PageNumbering::default()
            .with_start(Some(start))
            .with_format(format);
        vec![
            Section::new(setup())
                .with_page_numbering(numbers)
                .with_columns(columns)
                .with_blocks(vec![referencing(style, note)]),
        ]
    })
}

/// The number of each page of `laid`, and the text of the note `w0 …` on it, without its
/// spaces, which the ends of lines may hold or not.
fn note_texts(laid: &Paginated) -> Vec<(u32, String)> {
    numbered_texts(&laid.pages)
}

/// [`note_texts`] of `pages`.
fn numbered_texts(pages: &[Page]) -> Vec<(u32, String)> {
    pages
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let text = text_of(page).replace(' ', "");
            // The line of the body, on the first page.
            let body = if index == 0 { "A" } else { "" };
            let note = text.strip_prefix(body).expect("the line of the body");
            (page.number, note.to_owned())
        })
        .collect()
}

/// Checks that `pages` hold the words `w0` to `w<count>`, each once and in order, with the
/// number of the page it starts on, as `text_of` writes it, after every `every`th. Returns the
/// numbers shown.
fn check(
    pages: &[(u32, String)],
    (count, every): (usize, usize),
    text_of: impl Fn(u32) -> String,
) -> Vec<u32> {
    let all: String = pages.iter().map(|(_, text)| text.as_str()).collect();
    let mut at = 0;
    let mut numbers = Vec::new();
    let expect = |text: &str, at: &mut usize| {
        let rest = &all[*at..];
        assert!(
            rest.starts_with(text),
            "{text} is not at {at}: {:.60}",
            rest
        );
        *at += text.len();
    };
    for word in 0..count {
        expect(&format!("w{word}"), &mut at);
        if (word + 1) % every == 0 {
            expect("[", &mut at);
            let mut end = 0;
            let page = pages.iter().find(|(_, text)| {
                end += text.len();
                end > at
            });
            let number = page.expect("a page").0;
            expect(&text_of(number).replace(' ', ""), &mut at);
            expect("]", &mut at);
            numbers.push(number);
        }
    }
    assert_eq!(at, all.len(), "more than the note: {}", &all[at..]);
    numbers
}

#[test]
fn a_page_number_in_a_footnote_that_goes_on_is_that_of_the_page_it_stands_on() {
    // A note of one paragraph and of many over the pages from 8 on, with a number after every
    // third word: every number is that of its page, where it is as wide as that of the page
    // before, wider or narrower, and no word is lost or drawn twice.
    for (start, format) in [
        (8, NumberFormat::Decimal),
        (98, NumberFormat::Decimal),
        (6, NumberFormat::LowerRoman),
        (26, NumberFormat::UpperLetter),
        (19, NumberFormat::CardinalText),
    ] {
        for paragraphs in [1, 4, 40] {
            const WORDS: usize = 240;
            let each = WORDS / paragraphs;
            let document = noted((start, format.clone()), Columns::default(), |style| {
                (0..paragraphs)
                    .map(|n| paragraph(style, counted(style, n * each, each, 3), exact()))
                    .collect()
            });
            let (laid, messages) = lay_unchecked(&document);
            let numbers = check(&note_texts(&laid), (WORDS, 3), |page| {
                match written(page, &format, Words::English) {
                    Written::Text(text) => text,
                    other => panic!("{page} in {format:?} is {other:?}"),
                }
            });
            let what = format!("{format:?} in {paragraphs} paragraphs");
            assert!(laid.pages.len() > 2, "{what}: {} pages", laid.pages.len());
            for page in &laid.pages {
                assert!(numbers.contains(&page.number), "{what}: {}", page.number);
            }
            assert!(
                messages.iter().all(|m| !m.contains("number")),
                "{what}: {messages:?}"
            );
        }
    }
}

/// Gives the footnotes of `document` separators and a continuation notice of `separator` and
/// `notice` empty lines, or none for 0: less of a note stands on a page than its body holds.
fn separate(document: &mut Document, style: RunStyleId, (separator, notice): (usize, usize)) {
    let empty = |count| -> Vec<Block> {
        (0..count)
            .map(|_| paragraph(style, Vec::new(), exact()))
            .collect()
    };
    document.set_note_separators(
        NoteKind::Footnote,
        NoteSeparators::default()
            .with_separator(empty(separator))
            .with_continuation_separator(empty(separator))
            .with_continuation_notice(empty(notice)),
    );
}

#[test]
fn what_of_a_footnote_a_page_had_no_room_for_shows_the_number_of_the_one_it_goes_on_to() {
    // A note of many paragraphs of a line, each with a number, and of paragraphs of several
    // lines, under a separator and over a continuation notice, over one, two and three columns
    // of each page. They leave the note less room than the body has, for which its numbers are
    // laid out: what goes on to the next column shows the number of the page already, and
    // keeps it where more of the note is laid out again below it; what goes on to the next
    // page shows that of the page before, and is laid out again above more that does.
    for columns in [1, 2, 3] {
        for special in [(1, 0), (2, 0), (3, 0), (1, 1), (2, 2)] {
            for each in [1, 5] {
                const WORDS: usize = 150;
                let document = document(|style, document| {
                    separate(document, style, special);
                    let blocks = (0..WORDS / each)
                        .map(|n| paragraph(style, counted(style, n * each, each, 1), exact()))
                        .collect::<Vec<_>>();
                    let note = document.add_note(Note::new(NoteKind::Footnote, blocks));
                    vec![
                        Section::new(setup())
                            .with_columns(
                                Columns::default()
                                    .with_count(columns)
                                    .with_spacing(Pt(10.0)),
                            )
                            .with_blocks(vec![referencing(style, note)]),
                    ]
                });
                let (laid, messages) = lay_unchecked(&document);
                assert!(laid.pages.len() > 2, "{} pages", laid.pages.len());
                check(&note_texts(&laid), (WORDS, 1), |page| page.to_string());
                assert!(
                    messages.iter().all(|m| !m.contains("number")),
                    "{messages:?}"
                );
            }
        }
    }
}

#[test]
fn every_page_number_in_random_footnotes_and_header_rows_is_that_of_its_page() {
    // Sections in columns of one width and of several, each of lines that reference notes, and
    // of tables whose header rows and rows reference some too, over many pages.
    let mut numbers = Numbers(7);
    let mut shown = (0, 0);
    for case in 0..40 {
        let (document, (words, of_notes)) = random(&mut numbers);
        let (laid, messages) = lay_unchecked(&document);
        let mut drawn = (0, 0);
        for page in &laid.pages {
            let text = text_of(page).replace(' ', "");
            for (at, _) in text.match_indices('[') {
                let number = text[at + 1..].split(']').next().expect("a number");
                assert_eq!(number, page.number.to_string(), "case {case}: {text}");
                if text[..at].ends_with('H') {
                    drawn.1 += 1;
                } else {
                    drawn.0 += 1;
                }
            }
        }
        // Lines that end elsewhere at another width can come twice, which is reported.
        let twice = messages.iter().any(|m| m.contains("another width"));
        assert!(
            drawn.0 == words || (twice && drawn.0 > words),
            "case {case}: {} of {words}",
            drawn.0
        );
        assert!(
            messages.iter().all(|m| !m.starts_with(KEPT)),
            "{messages:?}"
        );
        shown.0 += of_notes;
        shown.1 += drawn.1;
    }
    // The documents hold what the test is about.
    assert!(shown.0 > 1_000 && shown.1 > 100, "{shown:?}");
}

/// A document of random notes and tables with the number of their page in brackets, how many
/// such numbers it shows besides those of header rows, which come after an `H`, and how many
/// of them are in notes.
fn random(numbers: &mut Numbers) -> (Document, (usize, usize)) {
    let mut words = 0;
    let mut of_notes = 0;
    let document = document(|style, document| {
        let special = (numbers.below(4), numbers.below(3));
        separate(document, style, special);
        let mut sections = Vec::new();
        for section in 0..=numbers.below(2) {
            let columns = match numbers.below(5) {
                0 => Columns::default(),
                1 => wide(&[100.0, 140.0]),
                2 => Columns::default().with_count(3).with_spacing(Pt(10.0)),
                _ => Columns::default().with_count(2).with_spacing(Pt(20.0)),
            };
            let mut blocks = Vec::new();
            for _ in 0..1 + numbers.below(4) {
                let mut reference = |numbers: &mut Numbers, most: usize| {
                    let each = 1 + numbers.below(4);
                    let count = 1 + numbers.below(most);
                    let blocks = (0..count)
                        .map(|n| paragraph(style, counted(style, n * each, each, 1), exact()))
                        .collect::<Vec<_>>();
                    of_notes += count * each;
                    let note = document.add_note(Note::new(NoteKind::Footnote, blocks));
                    referencing(style, note)
                };
                if numbers.below(2) == 0 {
                    blocks.push(reference(numbers, 60));
                    continue;
                }
                let row = |blocks| Row::default().with_cells([Cell::default().with_blocks(blocks)]);
                let header = vec![Inline::text("H[", style), page_field(style)];
                let header = [header, vec![Inline::text("]", style)]].concat();
                let mut rows = vec![row(vec![paragraph(style, header, exact())]).with_header(true)];
                for _ in 0..1 + numbers.below(40) {
                    let mut cell = Vec::new();
                    if numbers.below(8) == 0 {
                        cell.push(reference(numbers, 20));
                    } else {
                        cell.push(paragraph(style, vec![Inline::text("r", style)], exact()));
                    }
                    rows.push(row(cell).with_cant_split(numbers.below(2) == 0));
                }
                let table = Table::default()
                    .with_props(TableProps::default().with_layout(TableLayout::Fixed))
                    .with_grid([Pt(60.0)])
                    .with_rows(rows);
                blocks.push(table.into());
            }
            blocks.push(paragraph(style, vec![Inline::text("A", style)], exact()));
            let start = (section == 0).then(|| numbers.pick(&[1, 7, 95]));
            sections.push(
                Section::new(setup())
                    .with_page_numbering(PageNumbering::default().with_start(start))
                    .with_columns(columns)
                    .with_blocks(blocks),
            );
        }
        words = of_notes;
        sections
    });
    (document, (words, of_notes))
}

#[test]
fn a_page_number_in_a_table_or_text_box_of_a_footnote_is_that_of_its_page() {
    // A note of 24 paragraphs of a line, each a word and a cell or a box with the page's
    // number: the numbers on each page are its own.
    for boxed in [false, true] {
        let document = noted((8, NumberFormat::Decimal), Columns::default(), |style| {
            (0..24)
                .map(|_| {
                    let number = paragraph(style, vec![page_field(style)], exact());
                    if boxed {
                        paragraph(style, vec![float_of(number)], exact())
                    } else {
                        let cell = Cell::default().with_blocks([number]);
                        Table::default()
                            .with_grid([Pt(100.0)])
                            .with_rows([Row::default().with_cells([cell])])
                            .into()
                    }
                })
                .collect()
        });
        let (laid, messages) = lay_unchecked(&document);
        assert!(laid.pages.len() > 2, "{} pages", laid.pages.len());
        for page in &laid.pages {
            let text = text_of(page);
            let number = page.number.to_string();
            assert!(text.contains(&number), "boxed {boxed}: {text}");
            assert_eq!(
                text.replace(&number, "").replace(['A', ' '], ""),
                "",
                "boxed {boxed}, page {number}"
            );
        }
        assert!(
            messages.iter().all(|m| !m.contains("number")),
            "{messages:?}"
        );
    }
}

#[test]
fn a_page_number_in_a_text_box_of_a_paragraph_that_goes_on_is_that_of_its_page() {
    // A paragraph of a note with the page's number in brackets every four words and, after
    // it, a box with the page's number: those of the lines before the cut keep theirs, and the
    // boxes, whose fields count apart from the text's, have that of the page they are on.
    let document = noted((8, NumberFormat::Decimal), Columns::default(), |style| {
        let mut inlines = Vec::new();
        for _ in 0..60 {
            inlines.extend([
                words(4, style),
                Inline::text(" [", style),
                page_field(style),
            ]);
            inlines.push(Inline::text("] ", style));
            inlines.push(float_of(paragraph(style, vec![page_field(style)], exact())));
        }
        vec![paragraph(style, inlines, exact())]
    });
    let (laid, _) = lay_unchecked(&document);
    assert!(laid.pages.len() > 3, "{} pages", laid.pages.len());
    let mut numbers = 0;
    for page in &laid.pages {
        let number = page.number.to_string();
        let text = text_of(page).replace(['A', '[', ']', ' '], "");
        assert_eq!(text.replace(&number, ""), "", "page {number}: {text}");
        numbers += text.matches(&number).count();
    }
    assert_eq!(numbers, 120);
}

#[test]
fn a_text_box_that_a_wider_page_number_makes_taller_leaves_its_page_less_of_the_footnote() {
    // A note of sixty paragraphs, each a box in the text, fitted to its own: `A` and the
    // page's number, which goes to a second line from page 100 on. The box, its line and what
    // is below move with it: a page from 100 on holds fewer, none is lost or comes twice, and
    // none is past the bottom of the body.
    let of = |width: f64| -> Vec<(u32, usize)> {
        let document = noted((97, NumberFormat::Decimal), Columns::default(), |style| {
            let boxed = || {
                let text = vec![Inline::text("A ", style), page_field(style)];
                let shown = TextBox::new()
                    .with_insets(Insets::default())
                    .with_fit(TextBoxFit::ToText)
                    .with_blocks([paragraph(style, text, exact())]);
                let size = Size::new(Pt(width), Pt(20.0));
                let object = InlineObject::new(ObjectContent::text_box(shown), size);
                let line = ParagraphProps::default().with_widow_control(false);
                paragraph(style, vec![Inline::Object(object)], line)
            };
            (0..60).map(|_| boxed()).collect()
        });
        let (laid, _) = lay_unchecked(&document);
        let pages = laid.pages.iter().enumerate().map(|(index, page)| {
            // Without the line of the body.
            let shown: Vec<_> = texts(page)
                .into_iter()
                .skip(usize::from(index == 0))
                .collect();
            assert!(shown.iter().all(|(.., y)| *y < 180.0), "{shown:?}");
            let text: String = shown.into_iter().map(|(text, ..)| text).collect();
            let text = text.replace(' ', "");
            let each = format!("A{}", page.number);
            assert_eq!(text.replace(&each, ""), "", "page {}: {text}", page.number);
            (page.number, text.matches(&each).count())
        });
        let pages: Vec<_> = pages.collect();
        assert_eq!(pages.iter().map(|(_, count)| count).sum::<usize>(), 60);
        pages
    };
    let on = |pages: &[(u32, usize)], number| pages.iter().find(|page| page.0 == number).copied();
    let taller = (15..60).map(f64::from).map(of).find(|pages| {
        let (before, after) = (on(pages, 99), on(pages, 100));
        before
            .zip(after)
            .is_some_and(|(before, after)| before.1 > after.1)
    });
    let pages = taller.expect("a width that holds the number of page 99 beside the letter only");
    let (_, before) = on(&pages, 99).expect("page 99");
    assert_eq!(on(&pages, 100), Some((100, before / 2)), "{pages:?}");
}

/// An object floating over the text at its line that shows a box of `block`.
fn float_of(block: Block) -> Inline {
    Inline::anchored(AnchoredObject::new(
        ObjectContent::text_box(TextBox::new().with_blocks([block])),
        Size::new(Pt(60.0), Pt(20.0)),
        HorizontalAnchor::default()
            .with_relative_to(HorizontalReference::Column)
            .with_placement(HorizontalPlacement::Offset(Pt(0.0))),
        VerticalAnchor::default()
            .with_relative_to(VerticalReference::Paragraph)
            .with_placement(VerticalPlacement::Offset(Pt(0.0))),
    ))
}

/// The text `page` draws, in drawing order.
fn text_of(page: &Page) -> String {
    texts(page).into_iter().map(|(text, ..)| text).collect()
}

#[test]
fn notes_that_wait_for_a_later_page_show_the_number_of_the_page_they_go_to() {
    // Twelve notes of four lines of their page's number, all referenced in the first line: two
    // pages hold what is left of the body for them, and the rest waits for the next.
    let document = document(|style, document| {
        let mut inlines = vec![Inline::text("A", style)];
        for _ in 0..12 {
            let lines = (0..4).map(|_| paragraph(style, vec![page_field(style)], exact()));
            let note = document.add_note(Note::new(NoteKind::Footnote, lines));
            inlines.push(Inline::note_reference(note, true, style));
        }
        let numbers = PageNumbering::default().with_start(Some(8));
        vec![
            Section::new(setup())
                .with_page_numbering(numbers)
                .with_blocks(vec![paragraph(style, inlines, exact())]),
        ]
    });
    let (laid, _) = lay_unchecked(&document);
    assert!(laid.pages.len() > 5, "{} pages", laid.pages.len());
    for page in laid.pages.iter().skip(1) {
        let text = text_of(page);
        assert_eq!(text.replace(&page.number.to_string(), ""), "", "{text}");
        assert!(!text.is_empty());
    }
}

#[test]
fn a_footnote_that_goes_on_at_another_width_shows_the_number_of_its_page() {
    // From page 98 on, a note over columns of two widths and pages of three each: every number
    // is that of its page. The line that goes on in a column of another width may start with
    // words already drawn, so each word is there, but not only once.
    const WORDS: usize = 300;
    let document = noted((98, NumberFormat::Decimal), wide(&[80.0, 160.0]), |style| {
        vec![paragraph(style, counted(style, 0, WORDS, 2), exact())]
    });
    let (laid, messages) = lay_unchecked(&document);
    assert!(laid.pages.len() > 2, "{} pages", laid.pages.len());
    let pages = note_texts(&laid);
    let all: String = pages.iter().map(|(_, text)| text.as_str()).collect();
    for word in 0..WORDS {
        assert!(all.contains(&format!("w{word}")), "w{word} is lost");
    }
    for (number, text) in &pages {
        let shown: Vec<&str> = text
            .split('[')
            .skip(1)
            .filter_map(|rest| rest.split_once(']'))
            .map(|(shown, _)| shown)
            .collect();
        assert!(!shown.is_empty(), "page {number}: {text}");
        for shown in shown {
            assert_eq!(shown, number.to_string(), "page {number}: {text}");
        }
    }
    assert!(
        messages.iter().all(|m| !m.starts_with(KEPT)),
        "{messages:?}"
    );
}

#[test]
fn a_page_number_that_the_end_of_a_column_takes_apart_ends_as_it_starts() {
    // A note of a word and the page's number in turn, over columns of two or three widths:
    // numbers in words, which go on to a second and a third line, and in digits, which a
    // column narrower than the number takes apart. Where the next column goes on in a number,
    // it is the one that starts before the cut, not what the layout at that width had there.
    const WORDS: usize = 120;
    let mut across = 0;
    for (format, start) in [
        (NumberFormat::CardinalText, 18),
        (NumberFormat::CardinalText, 97),
        (NumberFormat::UpperRoman, 17),
        (NumberFormat::Decimal, 98),
    ] {
        for widths in [&[80.0, 160.0][..], &[25.0, 200.0], &[110.0, 35.0, 60.0]] {
            for each in [3, WORDS] {
                let document = noted((start, format.clone()), wide(widths), |style| {
                    let blocks = (0..WORDS / each).map(|n| {
                        let props = exact().with_widow_control(false);
                        paragraph(style, counted(style, n * each, each, 1), props)
                    });
                    blocks.collect()
                });
                let (laid, messages) = lay_unchecked(&document);
                let shown = |page| match written(page, &format, Words::English) {
                    Written::Text(text) => text.replace([' ', '-'], ""),
                    other => panic!("{page} in {format:?} is {other:?}"),
                };
                stays_in_columns(&laid, widths);
                let pages = note_texts(&laid);
                across += ends_as_it_starts(&pages, WORDS, shown).expect("numbers of their pages");
                assert!(
                    messages.iter().all(|m| !m.starts_with(KEPT)),
                    "{messages:?}"
                );
            }
        }
    }
    assert!(across > 10, "{across} numbers go on to another page");
}

/// Checks that every letter on the pages of `laid`, whose text is in columns of the widths
/// `widths`, 20 apart, stands in the column its line starts in.
fn stays_in_columns(laid: &Paginated, widths: &[f64]) {
    for page in &laid.pages {
        for item in &page.items {
            let DisplayItem::Glyphs(run) = item else {
                continue;
            };
            let left = run.origin.x.0;
            let mut right = 0.0;
            for width in widths {
                right += 20.0 + width;
                if left < right {
                    break;
                }
            }
            // The spaces at the end of a line hang past it.
            let shown = run.clusters.iter().filter(|c| c.text != " ");
            for glyph in shown.flat_map(|cluster| &cluster.glyphs) {
                let at = left + glyph.x.0;
                assert!(at < right, "page {}: {at}, past {right}", page.number);
            }
        }
    }
}

/// Checks that every number in brackets on `pages`, a note of `w0[…]` to `w<count>[…]`, is to
/// its end that of the page it starts on, as `shown` writes it. The line that goes on in a
/// column of another width may repeat some of the text: whole numbers, or the rest of one that
/// stands there. Returns how many go on to another page, or the first that is another's.
fn ends_as_it_starts(
    pages: &[(u32, String)],
    count: usize,
    shown: impl Fn(u32) -> String,
) -> Result<usize, String> {
    let mut text = Vec::new();
    for (number, page) in pages {
        let letters = page.chars().filter(|letter| *letter != '-');
        text.extend(letters.map(|letter| (*number, letter)));
    }
    let all: String = text.iter().map(|(_, letter)| letter).collect();
    for word in 0..count {
        assert!(all.contains(&format!("w{word}[")), "w{word} is lost");
    }
    let mut across = 0;
    // What the last number started as, the page it started on and what of it stands there.
    let (mut number, mut page, mut here) = (String::new(), 0, String::new());
    let mut text = text.into_iter().peekable();
    while let Some((at, letter)) = text.next() {
        let word = letter == 'w' && text.peek().is_some_and(|(_, next)| next.is_ascii_digit());
        match letter {
            '[' => (number, page, here) = (shown(at), at, String::new()),
            ']' => {
                let whole = (0..=here.len()).any(|cut| {
                    let (start, end) = here.split_at(cut);
                    number.starts_with(start) && number.ends_with(end)
                });
                if !whole {
                    return Err(format!(
                        "{here} on page {at}, {number} on page {page}: {all}"
                    ));
                }
                across += usize::from(at != page);
                here.clear();
            }
            // The next word, or one repeated before the number has ended.
            _ if word => {
                here.clear();
                while text.next_if(|(_, next)| next.is_ascii_digit()).is_some() {}
            }
            _ => here.push(letter),
        }
    }
    Ok(across)
}

#[test]
fn page_numbers_that_are_not_laid_out_again_past_the_bound_are_reported() {
    // Notes of one paragraph over columns of two widths, which each page lays out again: past
    // the bound the numbers after stay as they are, which the report says of every note with
    // one, that in which the last number alone is past it too.
    let shown = |page| match written(page, &NumberFormat::CardinalText, Words::English) {
        Written::Text(text) => text.replace([' ', '-'], ""),
        other => panic!("{page} is {other:?}"),
    };
    let mut wrong = Vec::new();
    for count in 5..45 {
        let format = (97, NumberFormat::CardinalText);
        let document = noted(format, wide(&[70.0, 170.0]), |style| {
            let props = exact().with_widow_control(false);
            vec![paragraph(style, counted(style, 0, count, 1), props)]
        });
        let (laid, messages) = laid_within(&document, 0);
        let pages = numbered_texts(&laid.sink);
        if let Err(what) = ends_as_it_starts(&pages, count, shown) {
            let kept = messages.iter().filter(|m| m.starts_with(KEPT)).count();
            assert_eq!(kept, 1, "{count} words: {what}");
            wrong.push(count);
        }
    }
    assert!(wrong.len() > 5 && wrong[0] > 5, "{wrong:?}");
}

#[test]
fn every_column_takes_a_footnote_further_whatever_its_numbers() {
    // A note of one paragraph of words, each before the page's number, in columns that hold one
    // line of it, two or three, of one width and of several, from pages where the number gets
    // wider or narrower. Its line may break elsewhere with the number of its page, and end
    // before the cut: the column starts at the cut all the same and goes past it, with no word
    // lost, and every number that of its page.
    const WORDS: usize = 60;
    for (format, start) in [
        (NumberFormat::Decimal, 1),
        (NumberFormat::Decimal, 8),
        (NumberFormat::Decimal, 98),
        (NumberFormat::LowerRoman, 6),
        (NumberFormat::LowerRoman, 17),
        (NumberFormat::CardinalText, 18),
    ] {
        for widths in [
            &[90.0, 150.0][..],
            &[150.0, 90.0],
            &[110.0, 130.0],
            &[80.0, 160.0],
            &[60.0, 60.0, 60.0],
            &[50.0, 90.0, 60.0],
        ] {
            for height in [100.0, 80.0, 50.0] {
                let document = noted((start, format.clone()), wide(widths), |style| {
                    let spacing = Spacing::default().with_line(LineSpacing::Exact(Pt(height)));
                    let line = ParagraphProps::default()
                        .with_widow_control(false)
                        .with_spacing(spacing);
                    vec![paragraph(style, counted(style, 0, WORDS, 1), line)]
                });
                let (laid, _) = lay_unchecked(&document);
                let what = format!("{format:?} from {start}, {widths:?}, lines of {height}");
                let shown = |page| match written(page, &format, Words::English) {
                    Written::Text(text) => text.replace([' ', '-'], ""),
                    other => panic!("{page} in {format:?} is {other:?}"),
                };
                ends_as_it_starts(&note_texts(&laid), WORDS, shown).expect(&what);
                stays_in_columns(&laid, widths);
                let columns = reached(&laid, widths);
                // A number in words may take a column to itself and more.
                let words = format == NumberFormat::CardinalText;
                for (before, column) in columns.iter().zip(&columns[1..]) {
                    let further = column > before || (words && column == before);
                    assert!(further, "{what}: {before} and then {column}");
                }
                assert!(columns.len() < 3 * WORDS, "{what}: {}", columns.len());
            }
        }
    }
}

/// How far each column of the widths `widths`, 20 apart, that holds text of the note `w0 […]
/// w1 […]` on the pages of `laid` goes in it: twice the last word on it, and one more where
/// the number after it ends there too.
fn reached(laid: &Paginated, widths: &[f64]) -> Vec<usize> {
    let mut reached = Vec::new();
    let mut last = 0;
    for page in &laid.pages {
        let mut columns = vec![String::new(); widths.len()];
        // The spaces at the end of a line hang past it, and past the last column too.
        let shown = texts(page).into_iter();
        for (text, x, _) in shown.filter(|(text, ..)| !text.trim().is_empty()) {
            let mut right = 0.0;
            let column = widths.iter().position(|width| {
                right += 20.0 + width;
                x < right
            });
            columns[column.expect("a column")] += &text;
        }
        for text in columns {
            let word = text.rmatch_indices('w').find_map(|(at, _)| {
                let after = &text[at + 1..];
                let digits = after.find(|letter: char| !letter.is_ascii_digit());
                let (digits, after) = after.split_at(digits.unwrap_or(after.len()));
                Some((digits.parse::<usize>().ok()?, after.to_owned()))
            });
            // A column without a word holds the number after the last, or some of it.
            let (word, after) = word.unwrap_or((last / 2, text.clone()));
            if text.replace(['A', ' '], "").is_empty() {
                continue;
            }
            last = 2 * word + usize::from(after.contains(']'));
            reached.push(last);
        }
    }
    reached
}

#[test]
fn a_page_number_begun_at_the_end_of_a_page_ends_on_the_next_one_of_another_width() {
    // A note in words from page 97 to the first page of the next section, whose layout at its
    // width shows the number of that page already: a number that starts on page 97 ends
    // there, wherever the page ends in it, and none is left without its end. The report says
    // where words come twice, and only there.
    let (mut across, mut repeated) = (0, 0);
    for first in 0..12 {
        let document = document(|style, document| {
            let mut inlines = vec![Inline::text("A".repeat(first) + " ", style)];
            inlines.extend(counted(style, 0, 40, 1));
            let block = paragraph(style, inlines, exact().with_widow_control(false));
            let note = document.add_note(Note::new(NoteKind::Footnote, [block]));
            let numbers = PageNumbering::default().with_format(NumberFormat::CardinalText);
            let narrow = setup().with_size(PageSize::new(Pt(230.0), Pt(200.0)));
            vec![
                Section::new(setup())
                    .with_page_numbering(numbers.clone().with_start(Some(97)))
                    .with_blocks(vec![referencing(style, note)]),
                Section::new(narrow)
                    .with_page_numbering(numbers)
                    .with_blocks(vec![paragraph(style, vec![words(1, style)], exact())]),
            ]
        });
        let (laid, messages) = lay_unchecked(&document);
        let pages: Vec<(u32, String)> = laid
            .pages
            .iter()
            .map(|page| (page.number, text_of(page).replace([' ', 'A'], "")))
            .collect();
        let shown = |page| match written(page, &NumberFormat::CardinalText, Words::English) {
            Written::Text(text) => text.replace([' ', '-'], ""),
            other => panic!("{page} is {other:?}"),
        };
        across += ends_as_it_starts(&pages, 40, shown).expect("numbers of their pages");
        let all: String = pages.into_iter().map(|(_, text)| text).collect();
        let (starts, ends) = (all.matches('[').count(), all.matches(']').count());
        assert_eq!(starts, ends, "{first}: {all}");
        let twice = starts > 40;
        let told = messages
            .iter()
            .any(|m| m.contains("repeats part of that line"));
        assert_eq!(twice, told, "{first}: {all}");
        repeated += usize::from(twice);
    }
    assert!(
        across > 0 && (1..12).contains(&repeated),
        "{across}, {repeated}"
    );
}

#[test]
fn a_paragraph_with_a_page_number_below_the_one_cut_is_laid_out_whole_at_another_width() {
    // A note in columns of two widths, cut in the first lines of a paragraph without a number:
    // the paragraphs below it, of more lines than those, show the number of their page from
    // their first word on.
    for above in 0..40 {
        let document = noted((98, NumberFormat::Decimal), wide(&[80.0, 160.0]), |style| {
            let line = || exact().with_widow_control(false);
            let short = (0..above).map(|_| paragraph(style, words_of(style, 1), line()));
            let cut = paragraph(style, words_of(style, 14), line());
            let numbered = (0..4).map(|n| paragraph(style, counted(style, n * 12, 12, 1), line()));
            short.chain([cut]).chain(numbered).collect()
        });
        let (laid, _) = lay_unchecked(&document);
        let pages: Vec<(u32, String)> = note_texts(&laid)
            .into_iter()
            .map(|(page, text)| (page, text.replace('A', "")))
            .collect();
        ends_as_it_starts(&pages, 48, |page| page.to_string())
            .unwrap_or_else(|wrong| panic!("{above}: {wrong}"));
    }
}

/// `count` words of one letter.
fn words_of(style: RunStyleId, count: usize) -> Vec<Inline> {
    vec![Inline::text("AAA ".repeat(count), style)]
}

#[test]
fn a_footnote_goes_on_from_its_cut_where_a_page_of_another_width_has_a_narrower_number() {
    // A note from page 1000 to the first page of the next section, half as wide and numbered
    // from 1: the number before the cut takes three characters less at that width, and no word
    // after it is lost.
    for (from, to) in [(1000, 1), (1, 1000)] {
        const WORDS: usize = 60;
        let document = document(|style, document| {
            let mut inlines = vec![page_field(style), Inline::text(" ", style)];
            inlines.extend(counted(style, 0, WORDS, WORDS));
            let block = paragraph(style, inlines, exact());
            let note = document.add_note(Note::new(NoteKind::Footnote, [block]));
            let numbered = |start| PageNumbering::default().with_start(Some(start));
            let narrow = setup().with_size(PageSize::new(Pt(170.0), Pt(200.0)));
            vec![
                Section::new(setup())
                    .with_page_numbering(numbered(from))
                    .with_blocks(vec![referencing(style, note)]),
                Section::new(narrow)
                    .with_page_numbering(numbered(to))
                    .with_blocks(vec![paragraph(style, vec![words(1, style)], exact())]),
            ]
        });
        let (laid, _) = lay_unchecked(&document);
        let all: String = laid.pages.iter().map(text_of).collect();
        let all = all.replace(' ', "");
        for word in 0..WORDS {
            assert!(all.contains(&format!("w{word}")), "w{word} is lost: {all}");
        }
    }
}

/// `document` laid out, where footnotes may be laid out again for the numbers of their pages
/// up to `max_numbered` besides their share: how many pages, what the report says, and how
/// many paragraphs and tables of its footnotes were laid out again for those numbers.
fn numbered(document: &Document, max_numbered: usize) -> (usize, Vec<String>, usize) {
    let (laid, messages) = laid_within(document, max_numbered);
    (laid.sink.len(), messages, laid.numbered)
}

/// `document` laid out as [`numbered`] says, and what the report says.
fn laid_within(document: &Document, max_numbered: usize) -> (super::Laid<Vec<Page>>, Vec<String>) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let budgets = (
        (MAX_FRAME_DRAWN, MAX_FRAME_LAID, tables::MAX_TABLE_REDRAWN),
        (MAX_WRAP_LAID, super::MAX_COLUMN_LAID, max_numbered),
    );
    let laid = paginate_wrapping(
        document,
        (&mut fonts, &mut shaper),
        10_000,
        budgets,
        Vec::new,
    )
    .expect("pages");
    let report = fonts.into_report();
    let messages = report.iter().map(|entry| entry.message().to_owned());
    let messages = messages.collect();
    (laid, messages)
}

#[test]
fn a_page_lays_out_again_only_what_of_a_footnote_stands_on_it() {
    // A note of `count` paragraphs of a line with the number of its page, seven on the
    // first page and eight on each after, of which each is laid out again for its page once;
    // and as many notes of such a line, all waiting for the pages after that of their
    // references.
    for count in [140, 1400] {
        let line = |style| paragraph(style, vec![page_field(style)], exact());
        let one = noted((1, NumberFormat::Decimal), Columns::default(), |style| {
            (0..count).map(|_| line(style)).collect()
        });
        let (pages, messages, again) = numbered(&one, MAX_NUMBERED);
        assert!(pages >= count / 8, "{pages} pages");
        assert!(again <= count + pages, "{again} of {count}");
        assert!(messages.iter().all(|m| !m.starts_with(KEPT)));
        // The layout for a page holds what is laid out again for it, not for those before.
        assert_eq!(laid_within(&one, MAX_NUMBERED).0.numbered_held, 8);
        let many = document(|style, document| {
            let mut inlines = vec![Inline::text("A", style)];
            for _ in 0..count {
                let note = document.add_note(Note::new(NoteKind::Footnote, [line(style)]));
                inlines.push(Inline::note_reference(note, true, style));
            }
            vec![Section::new(setup()).with_blocks(vec![paragraph(style, inlines, exact())])]
        });
        let (pages, _, again) = numbered(&many, MAX_NUMBERED);
        assert!(pages >= count / 8, "{pages} pages");
        assert!(again <= count + 2 * pages, "{again} of {count}");
    }
}

#[test]
fn a_footnote_is_not_laid_out_again_for_pages_its_page_number_is_not_on() {
    // A paragraph over many pages that ends in the number of its page: only its last page
    // lays it out again.
    let document = noted((1, NumberFormat::Decimal), Columns::default(), |style| {
        let inlines = vec![
            words(400, style),
            Inline::text(" ", style),
            page_field(style),
        ];
        vec![paragraph(style, inlines, exact())]
    });
    let (pages, _, again) = numbered(&document, MAX_NUMBERED);
    assert!(pages > 4, "{pages} pages");
    assert_eq!(again, 1);
    let (laid, _) = lay_unchecked(&document);
    let last = laid.pages.last().expect("a page");
    assert!(text_of(last).ends_with(&last.number.to_string()));
}

#[test]
fn a_footnote_on_pages_without_room_shows_the_number_of_each() {
    // Margins that leave the body no height: each page takes a line of the note all the same,
    // with its number.
    let document = document(|style, document| {
        let line = || paragraph(style, vec![page_field(style)], exact());
        let lines: Vec<Block> = (0..6).map(|_| line()).collect();
        let note = document.add_note(Note::new(NoteKind::Footnote, lines));
        let margins = Margins::default()
            .with_top(Pt(150.0))
            .with_bottom(Pt(150.0));
        let setup = PageSetup::new(PageSize::new(Pt(300.0), Pt(200.0))).with_margins(margins);
        vec![Section::new(setup).with_blocks(vec![referencing(style, note)])]
    });
    let (laid, _) = lay_unchecked(&document);
    let mut lines = 0;
    for (number, text) in note_texts(&laid) {
        if !text.is_empty() {
            assert_eq!(text, number.to_string());
            lines += 1;
        }
    }
    assert_eq!(lines, 6);
}

#[test]
fn a_footnote_of_one_paragraph_over_many_pages_is_laid_out_again_up_to_a_bound() {
    // A paragraph of 25,000 characters with a number in every line: each page it goes on to
    // lays out the whole of it again, which the bound ends. All of it is drawn, and the report
    // says that the numbers after are those of a page before.
    let of = |words: usize| {
        noted((1, NumberFormat::Decimal), Columns::default(), |style| {
            let mut inlines = Vec::new();
            for _ in 0..words / 8 {
                inlines.push(self::words(8, style));
                inlines.extend([Inline::text(" ", style), page_field(style)]);
            }
            vec![paragraph(style, inlines, exact())]
        })
    };
    let (pages, messages, again) = numbered(&of(5_000), 100_000);
    assert!(pages > 50, "{pages} pages");
    let most = 100_000 / 25_000 + super::page_numbers::NUMBERED_SHARE;
    assert!((1..=most).contains(&again), "{again} times");
    assert!(messages.iter().any(|m| m.starts_with(KEPT)), "{messages:?}");
    // Within the bound every page it goes on to has its number.
    let (pages, messages, again) = numbered(&of(2_000), MAX_NUMBERED);
    assert!((20..=again + 1).contains(&pages), "{again} for {pages}");
    assert!(messages.iter().all(|m| !m.starts_with(KEPT)));
}

#[test]
fn the_labels_of_what_of_a_footnote_is_laid_out_for_each_page_count() {
    // A note of forty tables of a cell, each of the page's number under 100 empty items with
    // labels of 31 characters that draw nothing: laying one out again holds 3,100 characters
    // and more, where its content costs a hundred and a few.
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let mut cell = labelled(&mut document, &unseen(), (100, 0.01));
    cell.push(paragraph(style, vec![page_field(style)], exact()));
    let table = Table::default()
        .with_props(TableProps::default().with_layout(TableLayout::Fixed))
        .with_grid([Pt(100.0)])
        .with_rows([Row::default().with_cells([Cell::default().with_blocks(cell)])]);
    let tables: Vec<Block> = (0..40).map(|_| table.clone().into()).collect();
    let note = document.add_note(Note::new(NoteKind::Footnote, tables));
    document.add_section(Section::new(setup()).with_blocks(vec![referencing(style, note)]));
    let (_, messages, all) = numbered(&document, MAX_NUMBERED);
    assert!(all > 30, "{all}");
    assert!(!messages.iter().any(|m| m.starts_with(KEPT)));
    let (_, messages, again) = numbered(&document, 0);
    assert!((1..10).contains(&again), "{again} of {all}");
    assert!(messages.iter().any(|m| m.starts_with(KEPT)), "{messages:?}");
}

#[test]
fn a_footnote_that_goes_on_shows_the_number_as_the_section_of_its_page_writes_it() {
    // A note of 14 lines, each with the number of its page, from page 1 to page i, the first
    // of the next section: the same number in another format.
    let document = document(|style, document| {
        let line = || paragraph(style, vec![page_field(style)], exact());
        let lines: Vec<Block> = (0..14).map(|_| line()).collect();
        let note = document.add_note(Note::new(NoteKind::Footnote, lines));
        let roman = PageNumbering::default()
            .with_start(Some(1))
            .with_format(NumberFormat::LowerRoman);
        let after = paragraph(style, vec![words(1, style)], exact());
        vec![
            Section::new(setup()).with_blocks(vec![referencing(style, note)]),
            Section::new(setup())
                .with_page_numbering(roman)
                .with_blocks(vec![after]),
        ]
    });
    let (laid, _) = lay_unchecked(&document);
    let texts: Vec<String> = laid
        .pages
        .iter()
        .map(|page| text_of(page).replace('A', ""))
        .collect();
    assert_eq!(texts, ["1".repeat(7), "i".repeat(7)]);
}

#[test]
fn what_is_below_a_number_that_takes_another_line_moves_down() {
    // A note from page `start` on: seven lines there, and on the next page two paragraphs of
    // `length` digits and the page's number, then two lines. The lines of that page are 20 pt
    // apart, the last at its foot, however many its numbers take.
    let lines_after = |start: u32, length: usize| {
        let document = noted(
            (start, NumberFormat::Decimal),
            Columns::default(),
            |style| {
                let line = || paragraph(style, vec![Inline::text("A", style)], exact());
                let numbered = || {
                    let text = Inline::text(format!("{} ", "0".repeat(length)), style);
                    paragraph(style, vec![text, page_field(style)], exact())
                };
                let mut blocks: Vec<Block> = (0..7).map(|_| line()).collect();
                blocks.extend([numbered(), numbered(), line(), line()]);
                blocks
            },
        );
        let (laid, _) = lay_unchecked(&document);
        assert_eq!(laid.pages.len(), 2, "{length}");
        let mut lines: Vec<f64> = texts(&laid.pages[1])
            .into_iter()
            .map(|(_, _, y)| y)
            .collect();
        lines.sort_by(f64::total_cmp);
        lines.dedup();
        for pair in lines.windows(2) {
            assert!(
                (pair[1] - pair[0] - 20.0).abs() < 0.01,
                "{length}: {lines:?}"
            );
        }
        let last = lines.last().copied().unwrap_or(0.0);
        assert!((160.0..180.0).contains(&last), "{length}: {lines:?}");
        lines.len()
    };
    // One digit more is as wide as the number of page 100 is wider than that of page 99, so at
    // one length that of page 100 alone takes a line of its own.
    let counts = (44..54).map(|length| (lines_after(98, length), lines_after(99, length)));
    let counts: Vec<(usize, usize)> = counts.collect();
    let moved = counts.iter().filter(|&&counts| counts == (4, 6)).count();
    assert_eq!(moved, 1, "{counts:?}");
}

#[test]
fn the_rest_of_a_paragraph_without_a_number_goes_on_from_its_cut_above_one_with_it() {
    // A note from page 99 on: seven lines that fill that page, a paragraph that starts on page 100
    // with its number and goes on to page 101 without one, and a paragraph with that of page
    // 101. The number of page 100 moves the words of its paragraph along its lines, and those
    // on page 101 go on from where that page ends.
    const WORDS: usize = 140;
    for before in 0..6 {
        let document = noted((99, NumberFormat::Decimal), Columns::default(), |style| {
            let text = |range: Range<usize>| {
                let words = counted(style, range.start, range.len(), usize::MAX);
                let mut inlines = vec![
                    Inline::text("A".repeat(before), style),
                    Inline::text("[", style),
                    page_field(style),
                    Inline::text("] ", style),
                ];
                inlines.extend(words);
                paragraph(style, inlines, exact())
            };
            let line = || paragraph(style, vec![Inline::text("A", style)], exact());
            let mut blocks: Vec<Block> = (0..7).map(|_| line()).collect();
            blocks.extend([text(0..WORDS - 10), text(WORDS - 10..WORDS)]);
            blocks
        });
        let (laid, _) = lay_unchecked(&document);
        assert_eq!(laid.pages.len(), 3);
        let mut all = String::new();
        for (page, text) in note_texts(&laid) {
            let mut rest = text.replace('A', "");
            while let Some((words, numbered)) = rest.split_once('[') {
                all.push_str(words);
                let (number, after) = numbered.split_once(']').expect("a bracket");
                assert_eq!(number, page.to_string());
                rest = after.to_owned();
            }
            all.push_str(&rest);
        }
        let words: String = (0..WORDS).map(|word| format!("w{word}")).collect();
        assert_eq!(all, words, "{before}");
    }
}

#[test]
fn page_counts_in_a_footnote_that_goes_on_are_those_of_the_document_and_its_section() {
    // A note of 24 lines, `<its page>/<pages>/<pages of its section>`, over four pages, all but
    // the first of the next section: the counts stay those of its own section on them. The
    // footer has a page count too, so that the document is laid out until they settle. The same
    // without its page's number and with pages of another width after the first section.
    for (numbered, width) in [(true, 300.0), (false, 280.0)] {
        let document = document(|style, document| {
            let line = || {
                let slash = || Inline::text("/", style);
                let field = |kind| field_of(kind, style);
                let mut inlines = vec![
                    field(FieldKind::NumPages),
                    slash(),
                    field(FieldKind::SectionPages),
                ];
                if numbered {
                    inlines.splice(0..0, [page_field(style), slash()]);
                }
                paragraph(style, inlines, exact())
            };
            let lines: Vec<Block> = (0..24).map(|_| line()).collect();
            let note = document.add_note(Note::new(NoteKind::Footnote, lines));
            let text = |count| (0..count).map(|_| paragraph(style, vec![words(1, style)], exact()));
            vec![
                Section::new(setup())
                    .with_footers(HeaderFooterSet::default().with_primary(vec![paragraph(
                        style,
                        vec![
                            Inline::text("A", style),
                            field_of(FieldKind::NumPages, style),
                        ],
                        exact(),
                    )]))
                    .with_blocks(vec![referencing(style, note)]),
                Section::new(setup().with_size(PageSize::new(Pt(width), Pt(200.0))))
                    .with_blocks(text(20)),
            ]
        });
        let (laid, messages) = lay_unchecked(&document);
        let count = laid.pages.len();
        let own = laid.pages.iter().filter(|page| page.section == 0).count();
        assert!(own < count && count > 3, "{own} of {count} pages");
        let mut lines = 0;
        for page in &laid.pages {
            let mut line = format!("{count}/{own}");
            if numbered {
                line.insert_str(0, &format!("{}/", page.number));
            }
            let texts = texts(page).into_iter().map(|(text, ..)| text);
            let counts: Vec<String> = texts.filter(|text| text.contains('/')).collect();
            for text in &counts {
                assert_eq!(text, &line, "page {}", page.number);
            }
            lines += counts.len();
        }
        assert_eq!(lines, 24);
        assert!(
            messages.iter().all(|m| !m.contains("number")),
            "{messages:?}"
        );
    }
}

/// The font `font` with a document whose one style is of it, and the values of its fields on
/// the page numbered `page`, those before of the pages `earlier`.
fn values(document: &Document, page: u32, earlier: &[u32], format: &NumberFormat) -> FieldValues {
    let number = |&page: &u32| PageNumber {
        page,
        format: format.clone(),
    };
    FieldValues {
        page,
        format: format.clone(),
        pages: 1,
        section_pages: 1,
        notes: Arc::new(NoteNumbers::new(document)),
        note: None,
        of_endnotes: false,
        earlier: earlier.iter().map(number).collect(),
    }
}

/// `make`'s paragraph in a column `width` wide, laid out whole with the values `whole`, and
/// then again from the end of each of its lines with the values that `rest` gives for that.
fn from_each_line(
    font: Vec<u8>,
    (width, props): (f64, ParagraphProps),
    make: impl FnOnce(RunStyleId) -> Vec<Inline>,
    (whole, rest): (u32, impl Fn(usize) -> (u32, Vec<u32>)),
    format: &NumberFormat,
) -> (ParagraphLayout, Vec<ParagraphLayout>) {
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0))
            .with_kern_min(Some(Pt(0.0)))
            .with_ligatures(Ligatures::default().with_standard(true)),
    );
    let paragraph = Paragraph::new(style)
        .with_props(props)
        .with_inlines(make(style));
    let book = book(vec![font]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let location = Location::default();
    let laid = lay_out_with(
        &document,
        (&paragraph, None),
        Pt(width),
        (&mut fonts, &mut shaper),
        &location,
        Some(&values(&document, whole, &[], format)),
    );
    let rests = (1..laid.lines.len())
        .map(|line| {
            let (page, earlier) = rest(line);
            lay_out_rest(
                &document,
                (&paragraph, None),
                Pt(width),
                (&mut fonts, &mut shaper),
                (&location, &values(&document, page, &earlier, format)),
                laid.lines[..line].to_vec(),
            )
        })
        .collect();
    (laid, rests)
}

#[test]
fn the_rest_of_a_paragraph_after_lines_that_stay_is_broken_as_in_the_whole() {
    // From the end of each of its lines, a paragraph goes on with the lines it has laid out at
    // once: words that wrap, also where a run is shaped again at the cut, justified, with soft
    // hyphens, tabs, line breaks, one of them last, and floating objects at the cuts.
    let float = |style| float_of(paragraph(style, vec![Inline::text("A", style)], exact()));
    type Make = Box<dyn Fn(RunStyleId) -> Vec<Inline>>;
    let cases: Vec<(&str, Make)> = vec![
        ("words", Box::new(|style| vec![words(12, style)])),
        (
            "a word longer than a line",
            Box::new(|style| vec![Inline::text("A".repeat(40), style)]),
        ),
        (
            "soft hyphens and tabs",
            Box::new(|style| {
                (0..6)
                    .flat_map(|_| {
                        [
                            Inline::text("AAA", style),
                            Inline::soft_hyphen(style),
                            Inline::text("AAAA ", style),
                            Inline::tab(style),
                        ]
                    })
                    .collect()
            }),
        ),
        (
            "line breaks",
            Box::new(|style| {
                (0..3)
                    .flat_map(|_| [words(3, style), Inline::line_break(BreakClear::None, style)])
                    .collect()
            }),
        ),
        (
            "floating objects",
            Box::new(move |style| {
                (0..8)
                    .flat_map(|_| {
                        [
                            float(style),
                            Inline::text("AAAA", style),
                            float(style),
                            Inline::text(" ", style),
                            float(style),
                        ]
                    })
                    .collect()
            }),
        ),
    ];
    for (what, make) in &cases {
        for alignment in [Alignment::Start, Alignment::Both] {
            let props = exact().with_alignment(alignment);
            let font = with_kerned_space(minimal(), -100);
            let (whole, rests) = from_each_line(
                font,
                (52.0, props),
                make,
                (1, |_| (1, Vec::new())),
                &NumberFormat::Decimal,
            );
            assert!(rests.len() > 2, "{what}: {} lines", whole.lines.len());
            for (line, rest) in rests.iter().enumerate() {
                assert_eq!(rest.lines.len(), whole.lines.len(), "{what} from {line}");
                for (at, (a, b)) in rest.lines.iter().zip(&whole.lines).enumerate() {
                    assert_eq!(a, b, "{what}, {alignment:?}, from {line}, line {at}");
                }
            }
        }
    }
}

#[test]
fn a_cluster_that_a_page_number_forms_with_the_line_before_is_taken_apart() {
    // `A` and the page's number in letters, in lines of a character: `B` on page 2, `A` on page
    // 1, which the font joins with the `A` before it into one glyph. The line that stays has
    // the first, so the next has the second alone.
    let of = |width: f64, page: u32| {
        from_each_line(
            with_ligature_of_two(minimal(), 3),
            (width, exact()),
            |style| vec![Inline::text("A", style), page_field(style)],
            (page, |_| (1, Vec::new())),
            &NumberFormat::UpperLetter,
        )
    };
    let glyphs = |line: &Line| -> Vec<u16> {
        let glyphs = line.pieces.iter().filter_map(|piece| match &piece.kind {
            PieceKind::Text { run, glyphs, .. } => Some((run, glyphs)),
            _ => None,
        });
        glyphs
            .flat_map(|(run, range)| run.glyphs()[range.clone()].iter())
            .map(|glyph| glyph.glyph.to_u16())
            .collect()
    };
    // On page 1 from the start, in a line, they are one glyph.
    assert_eq!(glyphs(&of(100.0, 1).0.lines[0]), [3]);
    let (whole, rests) = of(7.0, 2);
    assert_eq!(whole.lines.len(), 2);
    let rest = &rests[0];
    assert_eq!(rest.itemized.text, "AA");
    assert_eq!(rest.lines.len(), 2);
    assert_eq!(rest.lines[0], whole.lines[0]);
    assert_eq!(rest.lines[1].range, 1..2);
    assert_eq!(glyphs(&rest.lines[1]), [2]);
}

/// Rows of a cell of the blocks `header` gives, repeated at the top of each page, and then
/// `count` rows of a line, the `n`th of the text `r<n>.`, in a column `width` wide.
fn headed(style: RunStyleId, header: Vec<Vec<Block>>, count: usize, width: f64) -> Block {
    let row = |blocks: Vec<Block>| Row::default().with_cells([Cell::default().with_blocks(blocks)]);
    let mut rows: Vec<Row> = header
        .into_iter()
        .map(|blocks| row(blocks).with_header(true))
        .collect();
    rows.extend((0..count).map(|n| {
        let text = Inline::text(format!("r{n}."), style);
        row(vec![paragraph(style, vec![text], exact())])
    }));
    Table::default()
        .with_props(TableProps::default().with_layout(TableLayout::Fixed))
        .with_grid([Pt(width)])
        .with_rows(rows)
        .into()
}

/// A document of one section in `columns`, of the pages numbered from `start` on in `format`,
/// that holds the blocks `make` gives.
fn numbered_from(
    (start, format): (u32, NumberFormat),
    columns: Columns,
    make: impl FnOnce(RunStyleId) -> Vec<Block>,
) -> Document {
    document(|style, _| {
        let numbers = PageNumbering::default()
            .with_start(Some(start))
            .with_format(format);
        vec![
            Section::new(setup())
                .with_page_numbering(numbers)
                .with_columns(columns)
                .with_blocks(make(style)),
        ]
    })
}

/// The pages of `laid`: the number of each, what it draws besides the rows `r<n>.`, by line
/// down each of its columns, and how many rows. Checks that the rows `r0.` to `r<count>.` are
/// each there once, in order.
fn headers_of(laid: &Paginated, count: usize) -> Vec<(u32, Vec<String>, usize)> {
    let mut rows = String::new();
    let pages = laid.pages.iter().map(|page| {
        let mut header: Vec<(f64, String)> = Vec::new();
        let before = rows.len();
        // Whether a row came after the header rows last drawn.
        let mut under = false;
        for (text, _, y) in texts(page) {
            if text.starts_with('r') {
                rows.push_str(&text);
                under = true;
                continue;
            }
            match header.last_mut().filter(|(line, _)| *line == y && !under) {
                Some((_, line)) => line.push_str(&text),
                None => header.push((y, text)),
            }
            under = false;
        }
        let on_page = rows.get(before..).unwrap_or("").matches('.').count();
        let header = header.into_iter().map(|(_, line)| line).collect();
        (page.number, header, on_page)
    });
    let pages = pages.collect();
    let all: String = (0..count).map(|n| format!("r{n}.")).collect();
    assert_eq!(rows, all);
    pages
}

#[test]
fn repeated_header_rows_show_the_number_of_each_page_they_stand_on() {
    // Forty rows under a header row of the page's number, in several formats, and under one
    // of a word with a second row of the number: each page shows its own, and every row stands
    // on one page.
    for (start, format) in [
        (8, NumberFormat::Decimal),
        (98, NumberFormat::Decimal),
        (6, NumberFormat::LowerRoman),
    ] {
        for word in [false, true] {
            let document = numbered_from((start, format.clone()), Columns::default(), |style| {
                let line = |inline| vec![paragraph(style, vec![inline], exact())];
                let mut header = vec![line(page_field(style))];
                if word {
                    header.insert(0, line(words(1, style)));
                }
                vec![headed(style, header, 40, 200.0)]
            });
            let (laid, messages) = lay_unchecked(&document);
            let pages = headers_of(&laid, 40);
            assert!(pages.len() > 4, "{} pages", pages.len());
            for (number, header, _) in pages {
                let Written::Text(text) = written(number, &format, Words::English) else {
                    panic!("{number}");
                };
                let mut expected = vec![text];
                if word {
                    expected.insert(0, "AAAA".to_owned());
                }
                assert_eq!(header, expected, "{format:?}");
            }
            assert!(
                messages
                    .iter()
                    .all(|m| !m.contains("header rows") && !m.contains("PAGE")),
                "{messages:?}"
            );
        }
    }
}

#[test]
fn header_rows_that_a_wider_number_makes_taller_leave_their_page_fewer_rows() {
    // A header row `AAAA 99`, whose number goes to a second line from page 100 on: seven rows
    // are under it on a page before, six on those after, and none is lost or comes twice.
    let of = |width: f64| {
        let document = numbered_from((98, NumberFormat::Decimal), Columns::default(), |style| {
            let line = vec![words(1, style), Inline::text(" ", style), page_field(style)];
            let header = vec![vec![paragraph(style, line, exact())]];
            vec![headed(style, header, 40, width)]
        });
        headers_of(&lay_unchecked(&document).0, 40)
    };
    // The narrowest column that holds `AAAA 99` in a line does not hold `AAAA 100`.
    let width = (40..100)
        .map(f64::from)
        .find(|&width| of(width)[0].1.len() == 1);
    let pages = of(width.expect("a width"));
    let counts: Vec<(u32, usize, usize)> = pages
        .iter()
        .map(|(number, header, rows)| (*number, header.len(), *rows))
        .collect();
    assert_eq!(
        counts,
        [
            (98, 1, 7),
            (99, 1, 7),
            (100, 2, 6),
            (101, 2, 6),
            (102, 2, 6),
            (103, 2, 6),
            (104, 2, 2),
        ]
    );
    for (number, header, _) in pages {
        let text: String = header.concat().replace(' ', "");
        assert_eq!(text, format!("AAAA{number}"));
    }
}

#[test]
fn header_rows_of_a_table_with_spacing_between_its_cells_stand_as_on_the_first_page() {
    // A header row `AAAA 99` in a table whose cells stand apart, whose number goes to a second
    // line from page 100 on: the header row and the rows under it on that page, repeated, are
    // where a table that starts there has them.
    let laid = |start: u32, width: f64| {
        let document = numbered_from(
            (start, NumberFormat::Decimal),
            Columns::default(),
            |style| {
                let line = vec![words(1, style), Inline::text(" ", style), page_field(style)];
                let header = vec![vec![paragraph(style, line, exact())]];
                let Block::Table(table) = headed(style, header, 40, width) else {
                    panic!("a table");
                };
                let props = TableProps::default()
                    .with_layout(TableLayout::Fixed)
                    .with_cell_spacing(Pt(3.0));
                vec![table.with_props(props).into()]
            },
        );
        lay_unchecked(&document).0
    };
    let lines = |laid: &Paginated| headers_of(laid, 40)[0].1.len();
    let width = (55..120)
        .map(f64::from)
        .find(|&width| lines(&laid(98, width)) == 1)
        .expect("a width");
    // The texts of a page: the header row's, and where the first letters of each row are.
    let places = |page: &Page| -> Vec<(String, f64, f64)> {
        let texts = texts(page).into_iter();
        texts
            .map(|(text, x, y)| {
                (
                    if text.starts_with('r') {
                        "r".to_owned()
                    } else {
                        text
                    },
                    x,
                    y,
                )
            })
            .collect()
    };
    let (long, short) = (laid(98, width), laid(100, width));
    assert_eq!(long.pages[2].number, 100);
    assert_eq!(places(&long.pages[2]), places(&short.pages[0]));
    let header = headers_of(&long, 40);
    assert_eq!((header[1].1.len(), header[2].1.len()), (1, 2));
}

#[test]
fn header_rows_are_laid_out_once_for_each_page_not_for_each_of_its_columns() {
    // A table over two columns of each page, its header row the page's number.
    let document = numbered_from(
        (8, NumberFormat::Decimal),
        Columns::default().with_count(2).with_spacing(Pt(20.0)),
        |style| {
            let header = vec![vec![paragraph(style, vec![page_field(style)], exact())]];
            vec![headed(style, header, 70, 100.0)]
        },
    );
    let (laid, _) = lay_unchecked(&document);
    let pages = headers_of(&laid, 70);
    assert_eq!(pages.len(), 5);
    for (number, header, rows) in pages {
        assert_eq!(header, [number.to_string(), number.to_string()]);
        assert_eq!(rows, 14);
    }
    let (headers, _) = headers_laid(&document, tables::MAX_TABLE_REDRAWN);
    // For the second column of the first page, and for each of the four after.
    assert_eq!(headers, (5, 9));
    // Each column costs what it draws, the number, its cluster and the cell above the line
    // below the header rows, and the first of a page at least what laying them out does: 3,
    // 4 and 3 on the pages of one digit, 4 and 4 on each of the three of two.
    assert_eq!(headers_laid(&document, 34).0, (5, 9));
    assert_eq!(headers_laid(&document, 33).0, (5, 8));
}

#[test]
fn the_labels_of_header_rows_laid_out_for_each_page_count() {
    // A header row of the page's number under 100 empty items with labels of 31 characters
    // that draw nothing, over twenty pages: laying it out holds 3,100 characters and more,
    // where its content costs a hundred and a few.
    let mut document = Document::default();
    let style = document.add_run_style(
        RunStyle::default()
            .with_fonts(RunFonts::new("Officewright Test"))
            .with_size(Pt(10.0)),
    );
    let mut header = labelled(&mut document, &unseen(), (100, 0.01));
    header.push(paragraph(style, vec![page_field(style)], exact()));
    let table = headed(style, vec![header], 110, 200.0);
    document.add_section(Section::new(setup()).with_blocks(vec![table]));
    let (_, copied) = headers_laid(&document, usize::MAX).0;
    assert!(copied > 14, "{copied}");
    let (_, copied) = headers_laid(&document, 10_000).0;
    assert_eq!(copied, 4);
}

/// How many times the header rows of `document` are laid out to be repeated, and how many
/// times they are, where table rows may draw `budget` again; and what the report says.
fn headers_laid(document: &Document, budget: usize) -> ((usize, usize), Vec<String>) {
    let book = book(vec![minimal()]);
    let mut fonts = Fonts::new(&book);
    let mut shaper = Shaper::new();
    let budgets = (
        (MAX_FRAME_DRAWN, MAX_FRAME_LAID, budget),
        (MAX_WRAP_LAID, super::MAX_COLUMN_LAID, MAX_NUMBERED),
    );
    let tools = (&mut fonts, &mut shaper);
    let laid = paginate_wrapping(document, tools, 10_000, budgets, Vec::new).expect("pages");
    let report = fonts.into_report();
    let messages = report.iter().map(|entry| entry.message().to_owned());
    ((laid.headers_laid, laid.headers_copied), messages.collect())
}

#[test]
fn header_rows_laid_out_for_each_page_take_no_more_than_table_rows_may_draw_again() {
    // A header row of a line of 200 soft hyphens, which draw nothing, and the page's number,
    // over twenty pages: each page costs what laying the row out does, not the little it draws.
    let of = |field: bool| {
        numbered_from((1, NumberFormat::Decimal), Columns::default(), |style| {
            let mut line: Vec<Inline> = (0..200).map(|_| Inline::soft_hyphen(style)).collect();
            line.push(if field {
                page_field(style)
            } else {
                Inline::text("7", style)
            });
            let header = vec![vec![paragraph(style, line, exact())]];
            vec![headed(style, header, 140, 200.0)]
        })
    };
    let left_out = "table header rows are not repeated past";
    let within = |(counts, messages): ((usize, usize), Vec<String>)| {
        let out = messages.iter().any(|m| m.starts_with(left_out));
        (counts, out)
    };
    // The row, its cell, its paragraph and its inlines, 204, for each page after the second,
    // whose layout every table with header rows has, and which costs what it draws.
    let numbered = of(true);
    assert_eq!(
        within(headers_laid(&numbered, usize::MAX)),
        ((19, 19), false)
    );
    assert_eq!(
        within(headers_laid(&numbered, 4 * 204 + 10)),
        ((5, 5), true)
    );
    assert_eq!(within(headers_laid(&numbered, 4 * 204)), ((4, 4), true));
    // Without a number they are laid out once and cost what they draw: the number, a cluster
    // of it and the cell above the line below them.
    let plain = of(false);
    assert_eq!(within(headers_laid(&plain, 4 * 204)), ((1, 19), false));
}

#[test]
fn page_counts_in_repeated_header_rows_are_those_of_the_document_and_its_section() {
    // `<its page>/<pages>/<pages of its section>` in the header row of a table over five
    // pages, in a document of six.
    let document = document(|style, _| {
        let slash = || Inline::text("/", style);
        let line = vec![
            page_field(style),
            slash(),
            field_of(FieldKind::NumPages, style),
            slash(),
            field_of(FieldKind::SectionPages, style),
        ];
        let header = vec![vec![paragraph(style, line, exact())]];
        let after = paragraph(style, vec![Inline::text("r35.", style)], exact());
        vec![
            Section::new(setup()).with_blocks(vec![headed(style, header, 35, 200.0)]),
            Section::new(setup()).with_blocks(vec![after]),
        ]
    });
    let (laid, _) = lay_unchecked(&document);
    let headers: Vec<Vec<String>> = headers_of(&laid, 36)
        .into_iter()
        .map(|(_, header, _)| header)
        .collect();
    let mut expected: Vec<Vec<String>> = (1..6).map(|page| vec![format!("{page}/6/5")]).collect();
    expected.push(Vec::new());
    assert_eq!(headers, expected);
}

#[test]
fn header_rows_after_the_rest_of_a_footnote_show_the_number_of_their_page() {
    // The first row of a table references a note of twenty lines, the rest of which fills page
    // 2 and leaves page 3 room for the header row and more: it shows 3 there, not 2.
    let document = document(|style, document| {
        let lines: Vec<Block> = (0..20)
            .map(|_| paragraph(style, vec![Inline::text("n", style)], exact()))
            .collect();
        let note = document.add_note(Note::new(NoteKind::Footnote, lines));
        let row = |inlines| {
            Row::default().with_cells([Cell::default().with_blocks([paragraph(
                style,
                inlines,
                exact(),
            )])])
        };
        let mut rows = vec![
            row(vec![page_field(style)]).with_header(true),
            row(vec![
                Inline::text("r", style),
                Inline::note_reference(note, true, style),
            ]),
        ];
        rows.extend((0..12).map(|_| row(vec![Inline::text("r", style)])));
        let table = Table::default().with_grid([Pt(200.0)]).with_rows(rows);
        vec![Section::new(setup()).with_blocks(vec![table.into()])]
    });
    let (laid, _) = lay_unchecked(&document);
    assert!(laid.pages.len() > 3, "{} pages", laid.pages.len());
    for page in &laid.pages {
        let text = text_of(page);
        let shown = text.replace(['r', 'n'], "");
        let expected = if text.contains('r') {
            page.number.to_string()
        } else {
            String::new()
        };
        assert_eq!(shown, expected, "page {}: {text}", page.number);
    }
    assert!(!text_of(&laid.pages[1]).contains('r'));
}
