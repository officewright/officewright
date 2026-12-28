//! Itemizing a paragraph: its text in one string, cut into runs that each have one
//! formatting, one face and one script, so that each run can be shaped whole; and the
//! inlines that are not text, in order.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::ops::Range;
use std::sync::Arc;

use officewright_core::Pt;
use officewright_font::{FaceId, FontFace, ScriptMetrics};
use unicode_script::{Script, UnicodeScript};

use crate::check_box::CheckBox;
use crate::east_asian::{self, Cell};
use crate::fonts::{Choice, Fonts};
use crate::ir::{
    BreakKind, CompatMode, Document, Field, FieldKind, Inline, LevelAlignment, LinkTarget, NoteId,
    NumberFormat, PositionTab, RunFonts, RunStyle, RunStyleId, Suffix, VerticalPosition,
};
use crate::lines::no_font;
use crate::lists::Label;
use crate::metrics::{LineMetrics, StandInLine, TypoRule, line_metrics};
use crate::notes::NoteNumbers;
use crate::numbers::{UNREPRESENTABLE, Words, Written, cased, in_language, written};
use crate::report::{Location, ReportKind};
use crate::shape::{
    Features, NON_BREAKING_HYPHEN, Nominal, ShapeRequest, ShapedRun, Shaper, ShapingFace,
    combining_class,
};
use crate::slot::{Slot, slot};
use crate::symbol::SymbolFont;

/// The size of small capitals, as a fraction of the run's size, before it is rounded to a
/// half point ([`drawn_size`]).
pub(crate) const SMALL_CAPS_SCALE: f64 = 0.8;

/// The size of superscripts and subscripts, as a fraction of the run's size, before it is
/// rounded to a half point ([`drawn_size`]), in a face that recommends none.
pub(crate) const SUPERSCRIPT_SCALE: f64 = 0.65;

/// The most bytes of text a run has: a longer one is cut where a cluster starts, after a
/// space where there is one, so that shaping time and memory stay bounded per run.
pub(crate) const MAX_RUN_BYTES: usize = 4096;

/// A paragraph's content, itemized.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Itemized {
    /// The text as it is drawn: capitals where the formatting asks for them, symbol
    /// codes as the characters they stand for.
    pub(crate) text: String,
    /// The text the PDF gives for copying and searching: the document's, but for the
    /// characters drawn as capitals (`w:caps`, and lower-case letters in small capitals),
    /// which stand for the capitals drawn (E-greek-caps's and E-smallcaps-15's
    /// references), those of a symbol font, which stand for their codes
    /// ([`read_as_symbol`]), and symbol 00AD of another font, which stands for the hyphen
    /// drawn, all as in Word's PDF.
    pub(crate) source: String,
    pub(crate) items: Vec<Item>,
    /// The bytes of the drawn text that each `PAGE` field the layout computes shows.
    pub(crate) page_fields: Vec<Range<usize>>,
    /// How many items come before the paragraph's text where it begins with a page or
    /// column break ([`leading_breaks`]): those breaks and the floating objects among them.
    pub(crate) leading: usize,
    /// The list label the paragraph's text starts with, if it is a list item.
    pub(crate) label: Option<LabelItems>,
    /// The links, in order: none overlaps another, none is empty.
    pub(crate) links: Vec<LinkSpan>,
    /// The bookmarks the paragraph starts, in order, each where it starts.
    pub(crate) bookmarks: Vec<(Mark, Arc<str>)>,
}

/// A place between the pieces of a paragraph: after `item` items and `text` bytes of the
/// drawn text. A run of text may go on past it, as a link or bookmark does not cut the
/// text into runs: a text item is before or after it by the bytes of its text, any other
/// item by its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub(crate) item: usize,
    pub(crate) text: usize,
}

/// A link of a paragraph: what lies between its start and its end goes to its target.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LinkSpan {
    pub(crate) start: Mark,
    pub(crate) end: Mark,
    pub(crate) target: Arc<LinkTarget>,
}

/// Where a paragraph's list label is among its items: before it come only the breaks the
/// paragraph begins with ([`Itemized::leading`]), which take no room across a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LabelItems {
    /// The end of the label's own items: its text.
    pub(crate) text: usize,
    /// The end of its items with the suffix after it: a tab, a space or nothing.
    pub(crate) with_suffix: usize,
    /// How it stands at the start of the first line.
    pub(crate) alignment: LevelAlignment,
}

/// A piece of a paragraph.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Text(TextRun),
    Tab(RunStyleId),
    /// An absolute position tab.
    PositionTab(PositionTab, RunStyleId),
    Break(BreakKind, RunStyleId),
    /// The check box of a legacy form.
    CheckBox(CheckBox, RunStyleId),
    /// An inline object, by its path.
    Object(InlinePath),
    /// An anchored object, by its path; it takes no room in the line.
    Anchored(InlinePath),
    /// A note reference, by its path.
    NoteReference(InlinePath, RunStyleId),
    /// The line that separates notes from the text above them: as wide as the column
    /// (`true`), as some continuation separators above notes continued from the page before
    /// are, or as long as Word draws a separator.
    Separator(bool, RunStyleId),
}

/// Where an inline is: its position among the paragraph's inlines, then, for an inline in
/// a field's result, its position there, and so on into fields within fields.
pub(crate) type InlinePath = Vec<usize>;

/// A run of text in one formatting, face and script.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextRun {
    /// Its bytes of [`Itemized::text`].
    pub(crate) range: Range<usize>,
    /// Its bytes of [`Itemized::source`].
    pub(crate) source: Range<usize>,
    /// Where its drawn characters do not correspond one to one to its source characters,
    /// as a symbol whose code is no character has none: the bytes of the source of every
    /// drawn character, by the drawn character's first byte. Empty when they correspond one
    /// to one.
    pub(crate) sources: Vec<(usize, Range<usize>)>,
    pub(crate) style: RunStyleId,
    /// The face; `None` when there is no font at all, and nothing can be drawn.
    pub(crate) face: Option<FaceId>,
    pub(crate) size: Pt,
    /// The size the formatting gives, before small capitals reduce it: what kerning
    /// compares with its threshold.
    pub(crate) formatted_size: Pt,
    pub(crate) synthetic_bold: bool,
    pub(crate) synthetic_italic: bool,
    /// The face stands in for a font whose PDF Word writes with its typographic ascent
    /// (`Choice::typographic_ascent`).
    pub(crate) typographic_ascent: bool,
    /// How high its lines are where the face stands in for a font whose line height is
    /// known (`Choice::line_height`).
    pub(crate) line_height: Option<StandInLine>,
    /// The script, as an ISO 15924 code such as `Latn`; `Zyyy` for text that only has
    /// characters common to scripts.
    pub(crate) script: [u8; 4],
    /// The language, as a BCP 47 tag.
    pub(crate) language: Option<String>,
    /// The text is that of an East Asian font the layout lacks.
    pub(crate) cell: Option<Cell>,
}

impl TextRun {
    /// The vertical metrics of the run at the size its formatting gives, which small
    /// capitals, superscripts and subscripts do not change; `face` is its face.
    pub(crate) fn line_metrics(&self, face: Option<&ShapingFace>) -> LineMetrics {
        text_metrics(face, self.cell, self.line_height, self.formatted_size)
    }

    /// The horizontal scale of the run's glyphs in `face`, with the character scale of its
    /// `style` (`w:w`).
    pub(crate) fn h_scale(&self, style: Option<&RunStyle>, face: &ShapingFace) -> f64 {
        let scale = style.map_or(1.0, |style| f64::from(style.scale()) / 100.0);
        east_asian::h_scale(scale, self.cell, face.face())
    }
}

/// The vertical metrics of text at `size` in `face`, or those of the font the face stands in
/// for where they are known, as `line_height` says. Text in the `cell` of an East Asian font
/// the layout lacks has the common line of such fonts where they are not
/// ([`Choice::in_cell`]).
pub(crate) fn text_metrics(
    face: Option<&ShapingFace>,
    cell: Option<Cell>,
    line_height: Option<StandInLine>,
    size: Pt,
) -> LineMetrics {
    let own = match (cell, face) {
        (Some(_), _) => Cell::line(size),
        (None, Some(face)) => line_metrics(face.face(), size, TypoRule::default()),
        (None, None) => no_font(size),
    };
    own.standing_in(line_height, size)
}

/// What a character of the text is drawn with.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    style: RunStyleId,
    face: Option<FaceId>,
    size: Pt,
    /// The size the formatting gives, before small capitals reduce it.
    formatted_size: Pt,
    synthetic_bold: bool,
    synthetic_italic: bool,
    typographic_ascent: bool,
    line_height: Option<StandInLine>,
    /// Shared between the characters of a language, as each character has a look.
    language: Option<Arc<str>>,
    cell: Option<Cell>,
}

impl Look {
    /// Takes the face of `choice`.
    fn take(&mut self, choice: Choice) {
        self.face = choice.face;
        self.synthetic_bold = choice.synthetic_bold;
        self.synthetic_italic = choice.synthetic_italic;
        self.typographic_ascent = choice.typographic_ascent;
        self.line_height = choice.line_height;
    }
}

/// A character on its way into a run.
struct Placed {
    /// Its bytes of the drawn text.
    text: Range<usize>,
    /// Its bytes of the source text.
    source: Range<usize>,
    look: Look,
    script: Script,
}

/// The values of the fields the layout computes, for the page a paragraph is laid out
/// on, and the numbers of the notes.
#[derive(Clone, Debug)]
pub(crate) struct FieldValues {
    /// The page's number, for `PAGE`.
    pub(crate) page: u32,
    /// How the section writes page numbers, for a `PAGE` field without a format of its
    /// own.
    pub(crate) format: NumberFormat,
    /// The number of pages, for `NUMPAGES`.
    pub(crate) pages: u32,
    /// The number of pages of the section, for `SECTIONPAGES`.
    pub(crate) section_pages: u32,
    /// The numbers of the notes, one table for the whole layout.
    pub(crate) notes: Arc<NoteNumbers>,
    /// The note whose content is laid out, whose number its own number shows.
    pub(crate) note: Option<NoteId>,
    /// Whether what is laid out is a separator or the continuation notice of endnotes.
    pub(crate) of_endnotes: bool,
}

// The values are compared by the fields that vary from page to page: the notes' numbers
// are one table for the whole layout, compared by its address.
impl PartialEq for FieldValues {
    fn eq(&self, other: &Self) -> bool {
        (self.page, &self.format, self.pages, self.section_pages)
            == (other.page, &other.format, other.pages, other.section_pages)
            && Arc::ptr_eq(&self.notes, &other.notes)
            && self.note == other.note
            && self.of_endnotes == other.of_endnotes
    }
}

impl Eq for FieldValues {}

/// Itemizes `inlines` of a paragraph of `document`. Fonts are chosen through `fonts`,
/// which also collects what to report; `location` is the paragraph's. Every field shows
/// the result the document stores. Text cut for its length is shaped with a shaper of its
/// own, whose work counts toward no layout.
pub(crate) fn itemize(
    document: &Document,
    inlines: &[Inline],
    fonts: &mut Fonts<'_>,
    location: &Location,
) -> Itemized {
    let mut shaper = Shaper::with_capacity(0);
    itemize_with(
        document,
        (None, inlines),
        (fonts, &mut shaper),
        location,
        None,
    )
}

/// [`itemize`], the paragraph starting with `label` when it is a list item, and with
/// `fields` the values of the fields the layout computes: `PAGE`, `NUMPAGES` and
/// `SECTIONPAGES` show them, written in their format. Text cut for its length is shaped
/// with the layout's `shaper`, whose work it counts toward (#405).
pub(crate) fn itemize_with(
    document: &Document,
    (label, inlines): (Option<&Label>, &[Inline]),
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    location: &Location,
    fields: Option<&FieldValues>,
) -> Itemized {
    let mut builder = Builder {
        document,
        fonts,
        location,
        fields,
        out: Itemized::default(),
        pending: Vec::new(),
        path: Vec::new(),
        languages: Vec::new(),
        shaper,
        link: None,
    };
    let (leading, text_follows) = leading_breaks(document, inlines);
    let before_text = if text_follows { leading } else { 0 };
    let (breaks, text) = inlines
        .split_at_checked(before_text)
        .unwrap_or((&[], inlines));
    builder.inlines_from(0, breaks);
    builder.out.leading = builder.out.items.len();
    // Where nothing that shows follows the breaks, Word 2013's mode draws no label, neither
    // above the break nor on the next page (Word's reference of
    // `business/report-usds-tech-challenge-playbook`, mode 15, a list item of a page break
    // alone at the end of page 3). Earlier modes, which put the paragraph mark on the page
    // after the break, keep the label on the line of the break: a hypothesis until a Word
    // render.
    let alone = leading > 0 && !text_follows;
    let older = document.settings().compat_mode() < CompatMode::Word2013;
    if let Some(label) = label.filter(|_| !alone || older) {
        builder.label_outside_links(label);
    }
    builder.inlines_from(before_text, text);
    builder.flush();
    builder.end_link();
    builder.out
}

/// How many of `inlines`, a paragraph's, come before its text where it begins with a page
/// or column break, up to the last of the breaks it begins with, and whether anything that
/// shows follows them. The label, the first-line indent and the space above the paragraph go
/// with the text after the break (Word's references of `business/form-gsa-pacs-series-form`
/// and `business/report-hhs-usability-test-plan`, whose headings begin with a page break;
/// #791). Those references show it in the body. That the label and the first-line indent go
/// with the text in table cells, headers, footers, notes and text boxes too, where the break
/// starts no page but ends a line, and that the space above the paragraph stays above that
/// line there, are hypotheses until a Word render. Hidden inlines, marks and floating objects
/// show nothing in the line, before a break or after it; that a floating object before the
/// break leaves it the paragraph's beginning, and that one alone after it gives the label no
/// line, are hypotheses too.
fn leading_breaks(document: &Document, inlines: &[Inline]) -> (usize, bool) {
    let mut leading = 0;
    for (index, inline) in inlines.iter().enumerate() {
        if hidden(document, inline) {
            continue;
        }
        match inline {
            Inline::Break {
                kind: BreakKind::Page | BreakKind::Column,
                ..
            } => leading = index + 1,
            Inline::Anchored(_)
            | Inline::LinkStart { .. }
            | Inline::LinkEnd
            | Inline::Bookmark { .. } => {}
            Inline::Text { text, .. } if text.is_empty() => {}
            _ => return (leading, leading > 0),
        }
    }
    (leading, false)
}

struct Builder<'d, 'f, 'a> {
    document: &'d Document,
    fonts: &'f mut Fonts<'a>,
    location: &'d Location,
    /// The values of the fields the layout computes, when it computes them.
    fields: Option<&'d FieldValues>,
    out: Itemized,
    /// The characters since the last item that is not text.
    pending: Vec<Placed>,
    /// The path of the inline being itemized.
    path: InlinePath,
    /// The languages seen, shared by the looks that have them.
    languages: Vec<Arc<str>>,
    /// Shapes the text of a run cut for its length, to find where its clusters start: the
    /// layout's, so that the work counts toward the layout's (#405).
    shaper: &'f mut Shaper,
    /// The link open, where it started.
    link: Option<(Mark, Arc<LinkTarget>)>,
}

/// Whether `ch` is written from right to left. The layout shapes every run from left to right
/// and does not reorder bidirectional text yet, so such text is reported.
///
/// This stands for the bidirectional classes R, AL, RLE, RLO and RLI of UAX #9, which the
/// layout has no table of: the characters of every script that Unicode 17 writes from right
/// to left (their marks and punctuation count with them, being part of such text), and the
/// right-to-left controls and the Arabic punctuation of the Common script. What reads in
/// the order it is stored does not count: the digits of the Arabic, Hanifi Rohingya and
/// Garay scripts, the Arabic number signs, separators and percent signs, and Hebrew's
/// alternative plus sign, of classes AN, EN, ET and ES. Left out are the Siyaq numbers of
/// the Common script (class AL), which Word documents hardly hold.
pub(crate) fn right_to_left(ch: char) -> bool {
    match ch {
        // ARABIC SEMICOLON, QUESTION MARK and TATWEEL; RIGHT-TO-LEFT MARK, EMBEDDING,
        // OVERRIDE and ISOLATE.
        '\u{061B}' | '\u{061F}' | '\u{0640}' | '\u{200F}' | '\u{202B}' | '\u{202E}'
        | '\u{2067}' => true,
        _ => {
            let script = ch.script();
            let number = (ch.is_numeric()
                && matches!(
                    script,
                    Script::Arabic | Script::Hanifi_Rohingya | Script::Garay
                ))
                || matches!(
                    ch,
                    '\u{0600}'..='\u{0604}'
                        | '\u{0609}'
                        | '\u{060A}'
                        | '\u{066A}'..='\u{066C}'
                        | '\u{0890}'
                        | '\u{0891}'
                        | '\u{FB29}'
                );
            !number
                && matches!(
                    script,
                    Script::Adlam
                        | Script::Arabic
                        | Script::Avestan
                        | Script::Chorasmian
                        | Script::Cypriot
                        | Script::Elymaic
                        | Script::Garay
                        | Script::Hanifi_Rohingya
                        | Script::Hatran
                        | Script::Hebrew
                        | Script::Imperial_Aramaic
                        | Script::Inscriptional_Pahlavi
                        | Script::Inscriptional_Parthian
                        | Script::Kharoshthi
                        | Script::Lydian
                        | Script::Mandaic
                        | Script::Manichaean
                        | Script::Mende_Kikakui
                        | Script::Meroitic_Cursive
                        | Script::Meroitic_Hieroglyphs
                        | Script::Nabataean
                        | Script::Nko
                        | Script::Old_Hungarian
                        | Script::Old_North_Arabian
                        | Script::Old_Sogdian
                        | Script::Old_South_Arabian
                        | Script::Old_Turkic
                        | Script::Old_Uyghur
                        | Script::Palmyrene
                        | Script::Phoenician
                        | Script::Psalter_Pahlavi
                        | Script::Samaritan
                        | Script::Sidetic
                        | Script::Sogdian
                        | Script::Syriac
                        | Script::Thaana
                        | Script::Yezidi
                )
        }
    }
}

/// Characters that stay with the character before them, in its run and face: joiners,
/// variation selectors, the soft hyphen (in text, of the same run style only, see
/// `Builder::character`; as a symbol, of any), bidirectional controls, marks of the
/// Inherited script and every mark with a canonical combining class (Hebrew points, Arabic
/// harakat, viramas). Spacing marks of combining class 0, such as Devanagari vowel signs,
/// take the font chosen for them.
pub(crate) fn attaches(ch: char) -> bool {
    shows_nothing(ch) || ch.script() == Script::Inherited || combining_class(ch) > 0
}

/// Those of the characters that [`attaches`] names which show nothing themselves, so that
/// it does not matter whether a face has a glyph for them.
fn shows_nothing(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// The most characters that attach to one base which [`Builder::keep_together`] looks back
/// over: those of the Stream-Safe Text Format (UAX #15, section 13), which no language
/// needs more of.
const MAX_MARKS: usize = 30;

/// The text Word's PDF gives for symbol `code`, as written, of a symbol font that draws it
/// with its code `drawn`: that code, but for a code of Symbol or Wingdings written at
/// U+F020 to U+F0FF that Word knows a Unicode character for, which is that character.
///
/// Word's references read text of Officewright Test Symbol as the codes it is drawn with,
/// U+F041 for `A` and for symbols F041 and 0041 alike (`E-symbol-font`, cases 01, 02, 04 to
/// 06 and 16 to 24), and the symbol 00A3 of Wingdings 2 as U+F0A3
/// (`letter-dol-cobra-election-notice`); but Symbol's codes F0B7 and F02D as U+2022 and
/// U+2212 (`report-hhs-usability-test-plan`, `letter-cfo-controller-alert`,
/// `contract-hhs-sow-usability-testing`) and Wingdings' F0A7 and F0FC as U+25AA and U+2713
/// (`contract-hhs-sow-usability-testing`, `report-hhs-usability-test-report`), the
/// characters of [`SymbolFont`]'s tables, while the Wingdings bullet written U+00A8 reads
/// as U+F0A8 (`letter-cfpb-validation-notice`), not as the table's U+25FB. That Word reads
/// only codes written at U+F0xx by its tables, and every other code of those tables as
/// they do, is a hypothesis that fits these references: none shows a code of Symbol
/// written at U+0020 to U+00FF.
fn symbol_text(code: u32, drawn: char, table: Option<SymbolFont>) -> char {
    if (0xF020..=0xF0FF).contains(&code) {
        if let Some(ch) = table.and_then(|table| table.unicode(code)) {
            return ch;
        }
    }
    drawn
}

/// The text Word's PDF gives for character `typed` of text in a symbol font
/// ([`symbol_text`]): a character U+0020 to U+00FF, but a soft hyphen, reads as the code
/// U+F000 above it when the font draws it as that code (`as_code`), and Word reads it so
/// without making it a capital (`E-symbol-font`, case 13: U+F061 to U+F063 for `abc` in
/// `w:caps`).
fn read_as_symbol(typed: char, table: Option<SymbolFont>, as_code: bool) -> char {
    let drawn = Some(typed)
        .filter(|&ch| as_code && ('\u{20}'..='\u{FF}').contains(&ch) && ch != '\u{AD}')
        .and_then(|ch| char::from_u32(0xF000 | u32::from(ch)))
        .unwrap_or(typed);
    symbol_text(u32::from(typed), drawn, table)
}

impl Builder<'_, '_, '_> {
    fn inlines(&mut self, inlines: &[Inline]) {
        self.inlines_from(0, inlines);
    }

    /// Adds `inlines`, the first of them the one at `first` among its siblings.
    fn inlines_from(&mut self, first: usize, inlines: &[Inline]) {
        for (index, inline) in inlines.iter().enumerate() {
            self.path.push(first + index);
            self.inline(inline);
            self.path.pop();
        }
    }

    fn inline(&mut self, inline: &Inline) {
        // Hidden text is not drawn (`w:vanish`), nor are the tabs, breaks and marks of
        // a hidden run.
        if hidden(self.document, inline) {
            return;
        }
        let path = self.path.clone();
        match inline {
            Inline::Text { text, style, .. } => self.text(text, *style),
            Inline::Symbol {
                font, code, style, ..
            } => self.symbol(font, *code, *style),
            Inline::SoftHyphen { style, .. } => self.text("\u{00AD}", *style),
            Inline::NoBreakHyphen { style, .. } => self.text("\u{2011}", *style),
            Inline::Field(field) => self.field(field),
            Inline::Tab { style, .. } => self.item(Item::Tab(*style)),
            Inline::PositionTab { tab, style, .. } => self.item(Item::PositionTab(*tab, *style)),
            Inline::Break { kind, style, .. } => self.item(Item::Break(*kind, *style)),
            Inline::CheckBox {
                checked,
                size,
                style,
            } => self.check_box(*checked, *size, *style),
            Inline::Object(_) => self.item(Item::Object(path)),
            Inline::Anchored(_) => self.item(Item::Anchored(path)),
            Inline::NoteReference {
                note,
                custom_mark,
                style,
            } => {
                // The note's number, unless the text after it is the mark. A note that only
                // headers and footers reference has none: its references show no number,
                // and no page shows the note, as Word's render of
                // `E-footnote-header.docx` shows.
                if !custom_mark {
                    let number = self
                        .fields
                        .and_then(|values| values.notes.text(*note))
                        .map(str::to_owned);
                    if let Some(number) = number {
                        self.text(&number, *style);
                    }
                }
                self.item(Item::NoteReference(path, *style));
            }
            // The number of the note being laid out, as its reference shows it.
            Inline::NoteNumber { style, .. } => {
                let number = self
                    .fields
                    .and_then(|values| values.notes.text(values.note?))
                    .map(str::to_owned);
                if let Some(number) = number {
                    self.text(&number, *style);
                }
            }
            Inline::Separator { style, .. } => self.item(Item::Separator(false, *style)),
            // Word 2013 and later draw the continuation separator of footnotes as long as the
            // separator (mode 15: Word's renders of `E-footnote-long.docx`,
            // `E-footnote-long-notice.docx` and `E-footnote-no-room.docx`), but that of
            // endnotes as wide as the column (`E-endnote-pages.docx`). Word 2010 (mode 14)
            // draws both so wide (`business/form-ec-state-aid-notification-de` on its page 16,
            // `-el` on its pages 15, 16 and 20; `E-endnote-pages-14.docx`), and so do the older
            // modes here.
            Inline::ContinuationSeparator { style, .. } => {
                let wide = self.document.settings().compat_mode() < CompatMode::Word2013
                    || self.fields.is_some_and(|values| values.of_endnotes);
                self.item(Item::Separator(wide, *style));
            }
            Inline::LinkStart { target, .. } => {
                self.end_link();
                self.link = Some((self.mark(), Arc::clone(target)));
            }
            Inline::LinkEnd => self.end_link(),
            Inline::Bookmark { name, .. } => {
                let mark = self.mark();
                self.out.bookmarks.push((mark, Arc::from(name.as_str())));
            }
        }
    }

    fn item(&mut self, item: Item) {
        self.flush();
        self.out.items.push(item);
    }

    /// Adds a check box in run style `id`, of `size` or else as large as text of that style.
    fn check_box(&mut self, checked: bool, size: Option<Pt>, id: RunStyleId) {
        let style = self.style(id);
        let font = StyleFont::of(&style);
        let formatted = size.unwrap_or(font.size);
        let (_, face) = font.face(self.fonts);
        let face = face.as_deref().map(ShapingFace::face);
        let check_box = CheckBox {
            checked,
            formatted,
            drawn: drawn_size(&style, formatted, false, face),
        };
        self.item(Item::CheckBox(check_box, id));
    }

    /// Where the paragraph is: after the items so far and the text so far, which the
    /// characters waiting for a run are part of.
    fn mark(&self) -> Mark {
        Mark {
            item: self.out.items.len(),
            text: self.out.text.len(),
        }
    }

    /// Ends the link open, if there is one, here; one that holds nothing is left out.
    fn end_link(&mut self) {
        if let Some((start, target)) = self.link.take() {
            let end = self.mark();
            if end != start {
                self.out.links.push(LinkSpan { start, end, target });
            }
        }
    }

    /// Reports, once in the document, a feature the layout leaves out or shows otherwise.
    fn unsupported(&mut self, message: &str) {
        self.fonts.report_once(
            ReportKind::FeatureUnsupported,
            self.location,
            message.to_owned(),
        );
    }

    /// [`Builder::label`] outside the link open, if there is one, which goes on after it: a
    /// link that starts before the page break a paragraph begins with is not one of the label
    /// after the break.
    fn label_outside_links(&mut self, label: &Label) {
        let target = self.link.as_ref().map(|(_, target)| Arc::clone(target));
        self.end_link();
        self.label(label);
        self.link = target.map(|target| (self.mark(), target));
    }

    /// Adds a list item's label, in runs of its own, then its suffix. A label in hidden
    /// text is not drawn, nor its suffix.
    fn label(&mut self, label: &Label) {
        if self.style(label.style).hidden() {
            return;
        }
        self.text(&label.text, label.style);
        self.flush();
        let text = self.out.items.len();
        match label.suffix {
            Suffix::Tab => self.item(Item::Tab(label.style)),
            Suffix::Space => self.text(" ", label.style),
            Suffix::Nothing => {}
        }
        self.flush();
        self.out.label = Some(LabelItems {
            text,
            with_suffix: self.out.items.len(),
            alignment: label.alignment,
        });
    }

    fn style(&self, id: RunStyleId) -> RunStyle {
        self.document.run_style(id).cloned().unwrap_or_default()
    }

    /// Adds `text` in style `id`.
    fn text(&mut self, text: &str, id: RunStyleId) {
        let style = self.style(id);
        self.text_in(text, id, &style);
    }

    /// Adds `text` in style `id`, with the formatting `style`.
    fn text_in(&mut self, text: &str, id: RunStyleId, style: &RunStyle) {
        if style.rtl() || text.chars().any(right_to_left) {
            self.unsupported(
                "right-to-left text is laid out from left to right, its characters in the \
                 order they are stored",
            );
        }
        let turkic = style
            .language()
            .latin()
            .is_some_and(|tag| crate::slot::language_is(tag, &["tr", "az"]));
        // Greek capitals lose their tonos in text whose language is Greek, and keep it in
        // any other ([`uppercase`]).
        let greek = style
            .language()
            .latin()
            .is_some_and(|tag| crate::slot::language_is(tag, &["el"]));
        // Whether the letter before, past its other combining marks, was a small Greek
        // letter drawn as a capital in Greek: a combining tonos after it is left out, as
        // one composed with it is, and a combining dialytika with a tonos keeps the
        // dialytika. Hypothesis until a Word render: no case of `E-greek-caps` has a
        // combining tonos in Greek; in English Word keeps it (cases 03 and 04) after a
        // letter without a dialytika. That it keeps it after one with a dialytika too, where
        // it draws the composed ΐ without (case 01), is a hypothesis. The source of what
        // capitals draw is what they draw (below), so the source leaves the tonos out too.
        let mut raised_greek = false;
        for ch in text.chars() {
            if raised_greek && ch == '\u{344}' {
                let source = self.push_source(Some('\u{308}'));
                self.character('\u{308}', source, id, style, false);
                continue;
            }
            if raised_greek && ch == '\u{301}' {
                continue;
            }
            let lowercase = ch.is_lowercase();
            // A polytonic letter is not capitalized ([`polytonic`]); small capitals draw a
            // lower-case one as a smaller lower-case letter (`E-greek-caps`, case 13). Nor
            // does Word capitalize text in a symbol font: it draws "abc" in w:caps as typed,
            // and in w:smallCaps as smaller lower case, at the size of small capitals
            // (`E-symbol-font`, cases 13 and 14; #772).
            let upper = (style.caps() || (style.small_caps() && lowercase))
                && !polytonic(ch)
                && !self.symbol_code(ch, style);
            if !('\u{300}'..='\u{36F}').contains(&ch) {
                raised_greek = greek && upper && lowercase && is_greek(ch);
            }
            let drawn: Vec<char> = if upper {
                uppercase(ch, turkic, greek)
            } else {
                vec![ch]
            };
            let small = style.small_caps() && !style.caps() && lowercase;
            // A character capitals draw (`w:caps`, and a lower-case letter in small
            // capitals) stands for the capitals drawn, other characters for themselves.
            // Word's PDF text is what Word draws: in `E-greek-caps` Άλλες in `w:caps` reads
            // ΆΛΛΕΣ (case 05), Μάιος in `w:caps` and `w:smallCaps` ΜΑΙΟΣ in Greek and
            // ΜΆΙΟΣ in English, as drawn (cases 06, 07, 09 and 10), and ἄ, left small,
            // ἄ (case 12); in `E-smallcaps-15` hamburg in small capitals reads HAMBURG.
            // A list label "a." in `w:caps` reads "A." (`E-list-label-mark-style`, case 04).
            // That Latin and Cyrillic typed in lower case in `w:caps` read so too is a
            // hypothesis (#768), and so is that Word draws the capitals Unicode gives for a
            // letter without one of its own (ß, ŉ, ﬁ) or with one in another script (µ): no
            // reference shows either.
            let mut drawn = drawn.into_iter();
            if let Some(first) = drawn.next() {
                let source = self.push_source(Some(first));
                self.character(first, source, id, style, small);
            }
            // Capitals of several characters (ŉ is ʼN) have the look and script of the
            // first, and each stands for itself.
            for ch in drawn {
                let source = self.push_source(Some(ch));
                match self.pending.last() {
                    Some(previous) => {
                        let (look, script) = (previous.look.clone(), previous.script);
                        self.push_as(ch, source, look, script);
                    }
                    None => self.character(ch, source, id, style, small),
                }
            }
        }
    }

    /// Adds symbol `code` of `font` (`w:sym`).
    fn symbol(&mut self, font: &str, code: u16, id: RunStyleId) {
        let style = self.style(id);
        let code = u32::from(code);
        // A code that is neither a symbol font's (U+F020 to U+F0FF) nor a byte is a
        // Unicode character in that font.
        if !(0xF000..=0xF0FF).contains(&code) && code > 0xFF {
            if let Some(ch) = char::from_u32(code) {
                let fonts = RunFonts::new(font);
                self.text_in(&ch.to_string(), id, &style.clone().with_fonts(fonts));
                return;
            }
        }
        let (bold, italic) = (style.bold(), style.italic());
        let choice = self.fonts.choose(font, bold, italic);
        let written = char::from_u32(code);
        let table = SymbolFont::of(font);
        let symbol = choice.symbol;
        let low = code & 0xFF;
        // Symbol 00AD of a font that is no symbol font is no soft hyphen: Word draws it as a
        // hyphen in mid-line, in the symbol's font and size, ends no line at it and cuts the
        // word it is in where the word overflows ("Hamburgefontsiv-Hamburgefont" / "siv"),
        // and its PDF's text has a hyphen-minus there (`E-sym-plain-font`, cases 06 and 07,
        // Noto Sans between Calibri; #734). It is drawn as a non-breaking hyphen, which no
        // line ends before or after, and which the shaper draws with the font's glyph for
        // it, or its hyphen-minus where it has none (#719): Noto Sans's soft hyphen,
        // non-breaking hyphen and hyphen-minus have one advance. That other fonts are drawn
        // so, those without a soft hyphen included, is a hypothesis.
        if code == 0xAD && !symbol {
            let source = self.push_source(Some('-'));
            let face = self.face_for(NON_BREAKING_HYPHEN, choice, &style, bold, italic, font);
            let size = self.size_in(face, &style, style.size(), false);
            let look = self.look(id, &style, face, size, style.size(), Slot::Ascii);
            self.push(NON_BREAKING_HYPHEN, source, look);
            return;
        }
        // The font itself. A symbol font maps its codes at U+F020 to U+F0FF, or at U+0020
        // to U+00FF, and a code of either range stands for the same symbol. Another font
        // draws the code as it is written: Word draws symbol F0AD of Noto Sans with its
        // missing-glyph shape, not as U+00AD, a soft hyphen, and breaks no line at it
        // (`E-soft-hyphen-font`, cases 03 and 04; #509). That it draws its other codes so
        // too is a hypothesis.
        // What is drawn where the font has no glyph for the code: the code as written in a
        // font that is no symbol font, with its missing-glyph shape, but for a control
        // character, a space and a character that attaches to the one before, whose part in
        // the line (a break, a tab, a soft hyphen) it would take; else the code U+F000 above
        // the low byte, which has none.
        let mut missing = 0xF000 | low;
        if let Some(face) = choice.face.filter(|_| choice.installed) {
            let codes = if symbol {
                [Some(0xF000 | low), Some(low)]
            } else {
                let plain = |ch: char| !(ch.is_control() || ch.is_whitespace() || attaches(ch));
                if char::from_u32(code).is_some_and(plain) {
                    missing = code;
                }
                [Some(code), None]
            };
            for ch in codes.into_iter().flatten().filter_map(char::from_u32) {
                if self.fonts.has_glyph(face, ch) {
                    // In the PDF's text, a symbol font's symbol is the code it is drawn
                    // with ([`symbol_text`]); another font's, the code as written.
                    let text = if symbol {
                        Some(symbol_text(code, ch, table))
                    } else {
                        written
                    };
                    let source = self.push_source(text);
                    // A soft hyphen of a symbol font that maps its codes at U+0020 to
                    // U+00FF stays with the character before it, whatever the symbol's run
                    // style: no reference shows one.
                    if !self.attach(ch, &source) {
                        let size = self.size_in(choice, &style, style.size(), false);
                        let look = self.look(id, &style, choice, size, style.size(), Slot::Ascii);
                        self.push(ch, source, look);
                    }
                    return;
                }
            }
        }
        // The font that stands in for one that is no symbol font draws the code as it draws
        // text, but for a code at U+F000 to U+F0FF, which it need not have the same glyph
        // for as the font itself.
        if let Some(ch) =
            written.filter(|ch| !symbol && !choice.installed && code <= 0xFF && !ch.is_control())
        {
            let source = self.push_source(written);
            let face = self.face_for(ch, choice, &style, bold, italic, font);
            let size = self.size_in(face, &style, style.size(), false);
            let look = self.look(id, &style, face, size, style.size(), Slot::Ascii);
            self.push(ch, source, look);
            return;
        }
        // In the PDF's text, the symbol of a symbol font that is not installed, which Word
        // draws from the font itself, is the code it is drawn with, U+F000 above its low
        // byte: Word's PDF reads symbol 00A3 of Wingdings 2 as U+F0A3
        // (`letter-dol-cobra-election-notice`). So is the symbol of a symbol font that has
        // no glyph for it. Another font's is the code as written, installed or not: Word
        // reads symbols 0041 and 00E9 of Noto Sans as `A` and `é` (`E-sym-plain-font`,
        // cases 04 and 05).
        let text = if symbol {
            char::from_u32(0xF000 | low).map(|drawn| symbol_text(code, drawn, table))
        } else {
            written
        };
        let source = self.push_source(text);
        // A symbol font that is not installed: its code as the Unicode character it
        // stands for, from a font that has it.
        let unicode = table
            .filter(|_| !choice.installed)
            .and_then(|symbol| symbol.unicode(code));
        match unicode {
            Some(ch) => {
                self.fonts.report_symbols(font, self.location);
                // No symbol stands for a character that attaches (the tables' tests).
                let face = self.face_for(ch, choice, &style, bold, italic, font);
                let size = self.size_in(face, &style, style.size(), false);
                let look = self.look(id, &style, face, size, style.size(), Slot::Ascii);
                self.push(ch, source, look);
            }
            None => {
                let ch = char::from_u32(missing).unwrap_or('\u{FFFD}');
                // Reported unless the font has a glyph for what is drawn, as a font that is
                // no symbol font may have for the code U+F000 above a control character's.
                let drawn = choice.installed
                    && choice
                        .face
                        .is_some_and(|face| self.fonts.has_glyph(face, ch));
                if !drawn {
                    let why = if choice.installed {
                        "the font has no such symbol"
                    } else {
                        "the font is not installed"
                    };
                    self.fonts.report_once(
                        ReportKind::GlyphMissing,
                        self.location,
                        format!("symbol {code:04X} of \"{font}\" cannot be drawn: {why}"),
                    );
                }
                let size = self.size_in(choice, &style, style.size(), false);
                let look = self.look(id, &style, choice, size, style.size(), Slot::Ascii);
                self.push(ch, source, look);
            }
        }
    }

    /// The size text of `style` is drawn at in the face of `choice` ([`drawn_size`]). That a
    /// character another face draws, since the style's own lacks it, takes the size that face
    /// recommends, so that one superscript can have two sizes, is a hypothesis: no reference of
    /// Word shows one.
    fn size_in(&mut self, choice: Choice, style: &RunStyle, formatted: Pt, small: bool) -> Pt {
        // Only a superscript or a subscript takes its size from the face.
        let face = choice
            .face
            .filter(|_| style.vertical() != VerticalPosition::Baseline)
            .and_then(|face| self.fonts.face(face));
        drawn_size(
            style,
            formatted,
            small,
            face.as_deref().map(ShapingFace::face),
        )
    }

    /// The look of a character in `style`, in the face of `choice`.
    fn look(
        &mut self,
        id: RunStyleId,
        style: &RunStyle,
        choice: Choice,
        size: Pt,
        formatted_size: Pt,
        slot: Slot,
    ) -> Look {
        let language = match slot {
            Slot::EastAsia => style.language().east_asia(),
            Slot::ComplexScript => style.language().bidi(),
            Slot::Ascii | Slot::HighAnsi => style.language().latin(),
        };
        let language =
            language.map(
                |tag| match self.languages.iter().find(|known| &***known == tag) {
                    Some(known) => Arc::clone(known),
                    None => {
                        let tag: Arc<str> = Arc::from(tag);
                        self.languages.push(Arc::clone(&tag));
                        tag
                    }
                },
            );
        Look {
            style: id,
            face: choice.face,
            size,
            formatted_size,
            synthetic_bold: choice.synthetic_bold,
            synthetic_italic: choice.synthetic_italic,
            typographic_ascent: choice.typographic_ascent,
            cell: choice.cell,
            line_height: choice.line_height,
            language,
        }
    }

    /// Whether `ch` of a run in `style` is a code of a symbol font: a character of U+0020 to
    /// U+00FF whose font, by Word's rule, is one ([`Choice::symbol`]), which maps its codes
    /// there or at U+F020 to U+F0FF; but not a soft hyphen, which no symbol font draws. No
    /// reference has Symbol or Wingdings in capitals: that Word draws them as typed, as it
    /// does Officewright Test Symbol, is a hypothesis, and so is that a character outside
    /// that range is no code, and is capitalized.
    fn symbol_code(&mut self, ch: char, style: &RunStyle) -> bool {
        if !('\u{20}'..='\u{FF}').contains(&ch) || ch == '\u{AD}' {
            return false;
        }
        let (_, _, _, choice) = self.font_of(ch, style);
        choice.symbol
    }

    /// The font of `ch` in a run of `style` by Word's rule: its slot, whether it is bold and
    /// italic there, the family and the face chosen for it.
    fn font_of<'s>(
        &mut self,
        ch: char,
        style: &'s RunStyle,
    ) -> (Slot, (bool, bool), &'s str, Choice) {
        let slot = slot(ch, style);
        let (bold, italic) = if slot == Slot::ComplexScript {
            (style.bold_complex_script(), style.italic_complex_script())
        } else {
            (style.bold(), style.italic())
        };
        let family = slot.family(style.fonts());
        let choice = self.fonts.choose(family, bold, italic);
        (slot, (bold, italic), family, choice)
    }

    /// Adds `ch`, chosen a face by Word's rule, falling back to faces that have it.
    fn character(
        &mut self,
        ch: char,
        source: Range<usize>,
        id: RunStyleId,
        style: &RunStyle,
        small: bool,
    ) {
        // A soft hyphen of another run than the character before it keeps its own font
        // and size, which the hyphen drawn at a break there takes (E-soft-hyphen-font:
        // Word draws it in Noto Sans 20 pt after letters in Calibri 11 pt).
        let own_run = ch == '\u{00AD}'
            && self
                .pending
                .last()
                .is_some_and(|previous| previous.look.style != id);
        if !own_run && self.attach(ch, &source) {
            return;
        }
        let (slot, (bold, italic), family, choice) = self.font_of(ch, style);
        let formatted_size = if slot == Slot::ComplexScript {
            style.size_complex_script()
        } else {
            style.size()
        };
        let table = SymbolFont::of(family);
        // A symbol font that is not installed: its codes stand for Unicode characters,
        // drawn from a font that has them.
        let symbol = table.filter(|_| !choice.installed);
        let ch = match symbol.and_then(|symbol| symbol.unicode(u32::from(ch))) {
            Some(mapped) => {
                self.fonts.report_symbols(family, self.location);
                mapped
            }
            None => ch,
        };
        // A symbol font that is installed draws a character of U+0020 to U+00FF as its code
        // U+F020 to U+F0FF, where it has a glyph there, and Word reads it as that code: a
        // space in a run of a symbol font is no place to end a line, as for a symbol
        // (`w:sym`, #509). Word's reference of `E-symbol-font.docx` keeps such a run whole
        // on its line (cases 01 and 07, #720). A soft hyphen stays one, a place to end a
        // line with a hyphen, as no reference shows one in a symbol font.
        let code = choice
            .face
            .filter(|_| choice.installed && choice.symbol)
            .filter(|_| ('\u{20}'..='\u{FF}').contains(&ch) && ch != '\u{AD}')
            .and_then(|face| {
                char::from_u32(0xF000 | u32::from(ch))
                    .filter(|&code| self.fonts.has_glyph(face, code))
            });
        // In the PDF's text, the characters of a symbol font read as Word's PDF reads them
        // ([`read_as_symbol`]): those it draws as codes, and all of a symbol font that is
        // not installed, which Word draws from the font itself.
        let source = if choice.symbol {
            let as_code = !choice.installed || code.is_some();
            self.read_source_as(source, |typed| read_as_symbol(typed, table, as_code))
        } else {
            source
        };
        let ch = code.unwrap_or(ch);
        let face = self.face_for(ch, choice, style, bold, italic, family);
        let size = self.size_in(face, style, formatted_size, small);
        let look = self.look(id, style, face, size, formatted_size, slot);
        self.push(ch, source, look);
    }

    /// Adds `ch` to the run of the character before it, in its base's look and script,
    /// when `ch` [`attaches`] and there is a character before it; returns whether it did.
    fn attach(&mut self, ch: char, source: &Range<usize>) -> bool {
        if !attaches(ch) {
            return false;
        }
        self.keep_together(ch);
        let Some(previous) = self.pending.last() else {
            return false;
        };
        let (look, script) = (previous.look.clone(), previous.script);
        self.push_as(ch, source.clone(), look, script);
        true
    }

    /// Moves the character before `ch`, a mark that [`attaches`] to it, and the marks it
    /// has already, into the font for what their face lacks ([`Fonts::rest`]) where that
    /// face lacks the mark and that font has them all: a letter is drawn in one face with
    /// its marks.
    fn keep_together(&mut self, ch: char) {
        let Some(previous) = self.pending.last() else {
            return;
        };
        let (id, Some(face)) = (previous.look.style, previous.look.face) else {
            return;
        };
        if shows_nothing(ch) || self.fonts.has_glyph(face, ch) {
            return;
        }
        // The base and its marks, with what else is drawn for the character of the source
        // the base stands for.
        let mut cluster = Vec::new();
        let mut first = self.pending.len();
        for (index, placed) in self.pending.iter().enumerate().rev().take(MAX_MARKS + 1) {
            let Some(drawn) = self.out.text.get(placed.text.clone()) else {
                return;
            };
            cluster.extend(drawn.chars());
            first = index;
            let same_source = index
                .checked_sub(1)
                .and_then(|before| self.pending.get(before))
                .is_some_and(|before| before.source == placed.source);
            if !cluster.last().copied().is_some_and(attaches) && !same_source {
                break;
            }
        }
        let Some(&base) = cluster.last().filter(|&&base| !attaches(base)) else {
            return;
        };
        let style = self.style(id);
        let (_, (bold, italic), family, chosen) = self.font_of(base, &style);
        // Text in a font of its own, as a symbol's is, has no other for its rest.
        if chosen.face != Some(face) {
            return;
        }
        let Some(rest) = self.fonts.rest(family, bold, italic) else {
            return;
        };
        let Some(other) = rest.face else {
            return;
        };
        cluster.push(ch);
        if !cluster
            .iter()
            .all(|&ch| shows_nothing(ch) || self.fonts.has_glyph(other, ch))
        {
            return;
        }
        for placed in self.pending.iter_mut().skip(first) {
            placed.look.take(rest);
        }
        self.fonts.report_fallback(family, other, ch, self.location);
    }

    /// The face that draws `ch`: the chosen one if it has the character, else the font for
    /// what that one lacks ([`Fonts::drawing`]), else another of the run's four fonts, else
    /// any font that has it; else the chosen one, which draws its missing-glyph shape.
    /// East Asian text that only a font Word has would draw keeps that font's room
    /// ([`Cell`]). White space and control characters stay in the chosen face, which gives
    /// them its width whether it has glyphs for them or not.
    ///
    /// A face that cannot be embedded at all puts nothing into the PDF, so there white
    /// space and control characters, like the letters around them, are drawn in the face
    /// a space falls back to, and so is the missing-glyph shape of a character no font
    /// has (#553).
    fn face_for(
        &mut self,
        ch: char,
        choice: Choice,
        style: &RunStyle,
        bold: bool,
        italic: bool,
        family: &str,
    ) -> Choice {
        let Some(face) = choice.face else {
            return choice;
        };
        if ch.is_whitespace() || ch.is_control() {
            if self.fonts.embeds(face) {
                return choice;
            }
            let Some(other) = self.fallback(' ', style, bold, italic, family) else {
                return choice;
            };
            if let Some(face) = other.face {
                self.fonts.report_fallback(family, face, ch, self.location);
            }
            return other.in_cell(choice.cell, choice);
        }
        let drawing = self.fonts.drawing(ch, choice, family, bold, italic);
        if drawing.is_some_and(|drawing| drawing.face == choice.face) {
            return choice;
        }
        // Word draws a non-breaking hyphen of a font that has none with the font's
        // hyphen-minus, in the run's font (E-justify-nbsp-14 and -15, cases 02, 05 and 08;
        // #719); the shaper draws that glyph for it. A font that maps U+2011 to a glyph it
        // cannot embed falls back as for any other character (#217), and so does a symbol
        // font, whose code 2D need not be a hyphen.
        let lacks = |loaded: &ShapingFace| {
            loaded.face().glyph_id(NON_BREAKING_HYPHEN).is_none() && !loaded.face().is_symbol()
        };
        if ch == NON_BREAKING_HYPHEN
            && self.fonts.face(face).is_some_and(|loaded| lacks(&loaded))
            && self.fonts.has_glyph(face, '-')
        {
            return choice;
        }
        let missing = choice.cell.is_some();
        if let Some(other) = drawing.or_else(|| self.fallback(ch, style, bold, italic, family)) {
            match other.face {
                Some(other) if self.fonts.has_glyph(face, ch) => {
                    self.fonts.report_script(family, other, ch, self.location);
                }
                Some(other) => {
                    self.fonts.report_fallback(family, other, ch, self.location);
                }
                None => {}
            }
            // Another font of the run that is installed is one Word has too, with its line,
            // unless Word has the character in the font the layout lacks.
            let cell = Cell::of(ch, missing, true).filter(|_| missing || !other.installed);
            let drawn = other.in_cell(cell, choice);
            if drawn.on_common_line() {
                self.fonts.east_asian_line(family, bold, italic);
            }
            return drawn;
        }
        self.fonts.missing(ch, self.location);
        let shape = if self.fonts.embeds(face) {
            choice
        } else {
            self.fallback(' ', style, bold, italic, family)
                .unwrap_or(choice)
        };
        // A face that maps the character to a glyph it cannot embed is shaped with that glyph,
        // not with the missing-glyph shape.
        let mapped = shape
            .face
            .and_then(|face| self.fonts.face(face))
            .is_some_and(|loaded| loaded.face().glyph_id(ch).is_some());
        let drawn = shape.in_cell(Cell::of(ch, missing, mapped), choice);
        if drawn.on_common_line() {
            self.fonts.east_asian_line(family, bold, italic);
        }
        drawn
    }

    /// The face that draws `ch` in place of the one chosen for `family`, which lacks it: the
    /// font for what that one lacks ([`Fonts::drawing`]), another of the run's four fonts
    /// that has it, else any font that has it.
    fn fallback(
        &mut self,
        ch: char,
        style: &RunStyle,
        bold: bool,
        italic: bool,
        family: &str,
    ) -> Option<Choice> {
        let chosen = self.fonts.choose(family, bold, italic);
        if let Some(drawing) = self.fonts.drawing(ch, chosen, family, bold, italic) {
            return Some(drawing);
        }
        for other in Slot::ALL {
            let other_family = other.family(style.fonts());
            if crate::slot::same_family(other_family, family) {
                continue;
            }
            let other = self.fonts.choose(other_family, bold, italic);
            if let Some(other) = self.fonts.drawing(ch, other, other_family, bold, italic) {
                return Some(other);
            }
        }
        self.fonts.covering(ch, family, bold, italic)
    }

    /// A field: `PAGE`, `NUMPAGES` and `SECTIONPAGES` as their value when the layout
    /// computes them, written in the field's format, else the section's page number
    /// format for `PAGE` and decimal for the others, then in the field's case; every other
    /// field, and those without values, as the result the document stores. Word's error
    /// text for a number the format cannot represent keeps its case, a hypothesis until a
    /// reference shows it.
    fn field(&mut self, field: &Field) {
        let Some(values) = self.fields else {
            self.inlines(field.result());
            return;
        };
        if !computed(field.kind()) {
            self.fonts.report_once(
                ReportKind::FieldCached,
                self.location,
                "fields other than PAGE, NUMPAGES and SECTIONPAGES show the result the \
                 document stores"
                    .to_owned(),
            );
            self.inlines(field.result());
            return;
        }
        let (number, default) = match field.kind() {
            FieldKind::NumPages => (values.pages, &NumberFormat::Decimal),
            FieldKind::SectionPages => (values.section_pages, &NumberFormat::Decimal),
            // `PAGE`, the other kind the layout computes.
            _ => (values.page, &values.format),
        };
        let format = field.format().as_ref().unwrap_or(default);
        let style = self.style(field.style());
        let (words, known) = Words::of(style.language().latin());
        if !known && in_language(format) {
            self.unsupported(
                "numbers in words and ordinals in languages other than English and German are \
                 written in English",
            );
        }
        let start = self.out.text.len();
        match written(number, format, words) {
            Written::Text(text) => {
                self.text_in(&cased(text, field.case()), field.style(), &style);
            }
            Written::Decimal(text) => {
                self.unsupported(
                    "numbers in a format the layout does not write are written as decimal",
                );
                self.text_in(&text, field.style(), &style);
            }
            // Word writes its error text in bold.
            Written::Unrepresentable => {
                let bold = style.with_bold(true).with_bold_complex_script(true);
                self.text_in(UNREPRESENTABLE, field.style(), &bold);
            }
        }
        if *field.kind() == FieldKind::Page {
            self.out.page_fields.push(start..self.out.text.len());
        }
    }

    fn push(&mut self, ch: char, source: Range<usize>, look: Look) {
        self.push_as(ch, source, look, ch.script());
    }

    /// Adds `text`, if there is any, to the source text; returns its bytes there.
    fn push_source(&mut self, text: Option<char>) -> Range<usize> {
        let start = self.out.source.len();
        if let Some(ch) = text {
            self.out.source.push(ch);
        }
        start..self.out.source.len()
    }

    /// Makes each character of `source`, the bytes of the source text of the character
    /// being added, which end that text, read as `read` gives; returns their bytes after.
    fn read_source_as(
        &mut self,
        source: Range<usize>,
        read: impl Fn(char) -> char,
    ) -> Range<usize> {
        let Some(text) = self.out.source.get(source.start..) else {
            return source;
        };
        let text: String = text.chars().map(read).collect();
        self.out.source.truncate(source.start);
        self.out.source.push_str(&text);
        source.start..self.out.source.len()
    }

    fn push_as(&mut self, ch: char, source: Range<usize>, look: Look, script: Script) {
        let start = self.out.text.len();
        self.out.text.push(ch);
        self.pending.push(Placed {
            text: start..self.out.text.len(),
            source,
            look,
            script,
        });
    }

    /// Turns the pending characters into runs.
    fn flush(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        let scripts = resolve_scripts(&pending);
        let same = |a: usize, b: usize| {
            pending.get(a).map(|p| &p.look) == pending.get(b).map(|p| &p.look)
                && scripts.get(a) == scripts.get(b)
        };
        let mut start = 0;
        while start < pending.len() {
            let mut end = start + 1;
            let mut bytes = pending.get(start).map_or(0, |placed| placed.text.len());
            let mut too_long = false;
            while end < pending.len() && same(start, end) {
                let len = pending.get(end).map_or(0, |placed| placed.text.len());
                if bytes + len > MAX_RUN_BYTES {
                    too_long = true;
                    break;
                }
                bytes += len;
                end += 1;
            }
            // A run cut for its length ends where a cluster starts, as HarfRust forms
            // clusters in the run's face: a mark, a joiner or the rest of an Indic
            // syllable stays with its base, which the next run would otherwise draw after
            // a dotted circle. It ends after its last space that is followed by such a start,
            // else at the last such start. In a face HarfRust cannot read, only marks and
            // joiners stay with their base.
            if too_long {
                let script = scripts.get(start).copied().unwrap_or(Script::Common);
                let clusters = self.cluster_starts(&pending, start..end + 1, script);
                let text_at = |i: usize| {
                    pending
                        .get(i)
                        .and_then(|placed| self.out.text.get(placed.text.clone()))
                        .and_then(|text| text.chars().next())
                };
                let starts_cluster = |i: usize| {
                    let joins = text_at(i).is_some_and(attaches);
                    let shaped = clusters.as_ref().is_none_or(|starts| {
                        pending
                            .get(i)
                            .is_some_and(|placed| starts.binary_search(&placed.text.start).is_ok())
                    });
                    !joins && shaped
                };
                let after_space = (start + 1..=end).rev().find(|&i| {
                    text_at(i - 1).is_some_and(char::is_whitespace) && starts_cluster(i)
                });
                let cluster = (start + 1..=end).rev().find(|&i| starts_cluster(i));
                if let Some(cut) = after_space.or(cluster) {
                    end = cut;
                }
            }
            let (Some(first), Some(last)) = (pending.get(start), pending.get(end - 1)) else {
                break;
            };
            let script = scripts.get(start).copied().unwrap_or(Script::Common);
            let placed = pending.get(start..end).unwrap_or(&[]);
            // A symbol whose code is no character has no source.
            let expanded = placed.iter().any(|placed| placed.source.is_empty());
            let sources = if expanded {
                placed
                    .iter()
                    .map(|placed| (placed.text.start, placed.source.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            self.out.items.push(Item::Text(TextRun {
                range: first.text.start..last.text.end,
                source: first.source.start..last.source.end,
                sources,
                style: first.look.style,
                face: first.look.face,
                size: first.look.size,
                synthetic_bold: first.look.synthetic_bold,
                synthetic_italic: first.look.synthetic_italic,
                typographic_ascent: first.look.typographic_ascent,
                cell: first.look.cell,
                line_height: first.look.line_height,
                script: iso15924(script),
                formatted_size: first.look.formatted_size,
                language: first.look.language.as_deref().map(str::to_owned),
            }));
            start = end;
        }
    }
}

impl Builder<'_, '_, '_> {
    /// The bytes of the drawn text at which HarfRust starts a cluster when it shapes
    /// the characters `range` of `pending`, which have one look, in their face, script
    /// and language; `None` without a face HarfRust can read, or for a face whose runs are
    /// shaped nominally.
    fn cluster_starts(
        &mut self,
        pending: &[Placed],
        range: Range<usize>,
        script: Script,
    ) -> Option<Vec<usize>> {
        let first = pending.get(range.start)?;
        let last = pending.get(range.end.checked_sub(1)?)?;
        let face = self.fonts.face(first.look.face?)?;
        let text = self.out.text.get(first.text.start..last.text.end)?;
        let request = ShapeRequest {
            features: Features::default(),
            script: Some(iso15924(script)).filter(|code| code != b"Zyyy"),
            language: first.look.language.as_deref().map(str::to_owned),
        };
        let starts = self.shaper.cluster_starts(&face, text, &request)?;
        Some(starts.into_iter().map(|at| at + first.text.start).collect())
    }
}

/// The font of a run style where no character tells which of its four is meant, as for a tab or
/// a check box: that of complex scripts for complex-script or right-to-left text, else that of
/// Latin letters.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StyleFont<'s> {
    pub(crate) family: &'s str,
    pub(crate) size: Pt,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
}

impl<'s> StyleFont<'s> {
    pub(crate) fn of(style: &'s RunStyle) -> Self {
        if style.complex_script() || style.rtl() {
            Self {
                family: style.fonts().complex_script(),
                size: style.size_complex_script(),
                bold: style.bold_complex_script(),
                italic: style.italic_complex_script(),
            }
        } else {
            Self {
                family: style.fonts().ascii(),
                size: style.size(),
                bold: style.bold(),
                italic: style.italic(),
            }
        }
    }

    /// The face chosen for the font, and what else was chosen with it.
    pub(crate) fn face(self, fonts: &mut Fonts<'_>) -> (Choice, Option<Arc<ShapingFace>>) {
        let choice = fonts.choose(self.family, self.bold, self.italic);
        let face = choice.face.and_then(|id| fonts.face(id));
        (choice, face)
    }
}

/// The size text of `style` is drawn at in `face`, from the size its formatting gives:
/// smaller for the lowercase letters of small capitals (`small`), and for superscripts and
/// subscripts.
///
/// Word draws small capitals at [`SMALL_CAPS_SCALE`] of the size rounded to the nearest half
/// point: 7 pt at 9, 8.5 at 10.5, 9 at 11, 10.5 at 13, 17 at 21, 32 at 40 and 57.5 at 72, in
/// Liberation Sans and Carlito, which have no small capitals of their own, and in Noto
/// Sans, which has, in modes 12, 14 and 15 alike (`E-smallcaps-12.docx`, `-14.docx` and
/// `-15.docx`: the width of "hamburg" in small capitals against that of "HAMBURG" typed;
/// #767); Greek letters too, 9 pt at 11 in Noto Sans (`E-greek-caps.docx`, cases 02 and
/// 04). For a size in half points, as Word's sizes are, 0.8 of it never lies half-way
/// between two half points, so no tie needs a rule.
///
/// Word draws superscripts and subscripts at the size the face recommends for them, the
/// `OS/2` table's `ySuperscriptYSize` or `ySubscriptYSize` of the formatted size
/// ([`script_size`]), rounded to the nearest half point (#309, #715): in Calibri and
/// Liberation Sans, whose value is 1331 units of 2048, 5 pt at 8, 6 at 9, 6.5 at 10, 7 at
/// 11, 8 at 12, 10.5 at 16, 13 at 20, 15.5 at 24, 16 at 25, 22.5 at 35 and 31 at 48
/// (`E-superscript.docx`, `E-superscript-sizes.docx`, `E-subscript-drop.docx`); in Noto
/// Sans and Libre Barcode 128, whose value is 600 units of 1000, 15 pt at 25 and 43 at 72
/// (`E-subscript-drop.docx`). Known miss: at 45 pt in Calibri and Liberation Sans (29.246)
/// Word draws 29.5 pt where this gives 29 (`E-subscript-drop.docx`).
///
/// Small capitals in a superscript take the superscript's scale of their own rounded size,
/// rounded again: a hypothesis until a Word render. A size that rounds to nothing keeps its
/// fraction.
pub(crate) fn drawn_size(
    style: &RunStyle,
    formatted: Pt,
    small: bool,
    face: Option<&FontFace>,
) -> Pt {
    let mut size = formatted.0;
    if small {
        size = to_half_point(size * SMALL_CAPS_SCALE);
    }
    if style.vertical() != VerticalPosition::Baseline {
        let scaled = face
            .and_then(|face| script_size(style.vertical(), face, size))
            .unwrap_or(size * SUPERSCRIPT_SCALE);
        size = to_half_point(scaled);
    }
    Pt(size)
}

/// `size` rounded to the nearest half point, or as it is where that is nothing.
fn to_half_point(size: f64) -> f64 {
    let rounded = (size * 2.0).round() / 2.0;
    if rounded > 0.0 { rounded } else { size }
}

/// The size `face` recommends in its `OS/2` table for superscripts or subscripts, as
/// `vertical` says, of text at `size`; `None` for text on the baseline, for a face without
/// that table, and for a value of nothing or less or larger than the text itself, a
/// hypothesis: no font of Word's references has such a value.
fn script_size(vertical: VerticalPosition, face: &FontFace, size: f64) -> Option<f64> {
    let units = f64::from(script_metrics(vertical, face)?.size());
    let em = f64::from(face.units_per_em());
    (units > 0.0 && units <= em).then_some(units * size / em)
}

/// How far `face` recommends in its `OS/2` table to move superscripts up or subscripts
/// down, as `vertical` says, beside text at `size`; `None` for text on the baseline, for a
/// face without that table, and for a value of nothing or less, which would leave a script
/// on the baseline or move it the wrong way, a hypothesis: no font of Word's references
/// has such a value.
pub(crate) fn script_offset(vertical: VerticalPosition, face: &FontFace, size: f64) -> Option<f64> {
    let units = f64::from(script_metrics(vertical, face)?.offset());
    let em = f64::from(face.units_per_em());
    (units > 0.0 && em > 0.0).then_some(units * size / em)
}

fn script_metrics(vertical: VerticalPosition, face: &FontFace) -> Option<ScriptMetrics> {
    match vertical {
        VerticalPosition::Superscript => face.superscript_metrics(),
        VerticalPosition::Subscript => face.subscript_metrics(),
        _ => None,
    }
}

/// Whether the layout computes the value of a field of `kind` when it is given field
/// values, as for headers, footers and the body: then the field's stored result is not
/// laid out.
pub(crate) fn computed(kind: &FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Page | FieldKind::NumPages | FieldKind::SectionPages
    )
}

/// Whether `inline` of `document` is hidden (`w:vanish`), and so not laid out.
pub(crate) fn hidden(document: &Document, inline: &Inline) -> bool {
    inline_style(inline)
        .and_then(|id| document.run_style(id))
        .is_some_and(RunStyle::hidden)
}

/// The run style of an inline that has one.
fn inline_style(inline: &Inline) -> Option<RunStyleId> {
    match inline {
        Inline::Text { style, .. }
        | Inline::Symbol { style, .. }
        | Inline::SoftHyphen { style, .. }
        | Inline::NoBreakHyphen { style, .. }
        | Inline::Tab { style, .. }
        | Inline::PositionTab { style, .. }
        | Inline::Break { style, .. }
        | Inline::CheckBox { style, .. }
        | Inline::NoteReference { style, .. }
        | Inline::NoteNumber { style, .. }
        | Inline::Separator { style, .. }
        | Inline::ContinuationSeparator { style, .. } => Some(*style),
        // A field's result has styles of its own; objects and marks have none.
        Inline::Field(_)
        | Inline::Object(_)
        | Inline::Anchored(_)
        | Inline::LinkStart { .. }
        | Inline::LinkEnd
        | Inline::Bookmark { .. } => None,
    }
}

/// The uppercase of `ch`, the Turkic way for i in Turkish and Azerbaijani, and Greek as
/// Word draws it ([`greek_capital`]) where it is `greek`.
fn uppercase(ch: char, turkic: bool, greek: bool) -> Vec<char> {
    if turkic && ch == 'i' {
        return vec!['\u{0130}'];
    }
    if let Some(capital) = greek_capital(ch, greek) {
        return vec![capital];
    }
    ch.to_uppercase().collect()
}

/// The capital Word draws for a Greek small letter with a tonos where Unicode's differs,
/// in capitals and small capitals alike (`E-greek-caps`, #732):
/// - ΐ and ΰ become Ϊ and Ϋ, without the tonos, in every language (cases 01, 02, 06, 07,
///   09 and 10), where Unicode adds a combining tonos;
/// - in text whose language is Greek, the other letters lose their tonos and keep a
///   dialytika: Μάιος becomes ΜΑΙΟΣ (cases 06 and 07, `w:lang el-GR`), as
///   `business/form-ec-state-aid-notification-el` shows "Νομικό καθεστώς" in small
///   capitals as "ΝΟΜΙΚΟ ΚΑΘΕΣΤΩΣ";
/// - in any other language they keep it, as Unicode's capitals do: ΜΆΙΟΣ (cases 01 to 04
///   with the document's en-US, 09 and 10 with `w:lang en-US`). That text without a
///   language keeps it too is a hypothesis.
fn greek_capital(ch: char, greek: bool) -> Option<char> {
    match ch {
        '\u{390}' => return Some('\u{3AA}'),
        '\u{3B0}' => return Some('\u{3AB}'),
        _ => {}
    }
    if !greek {
        return None;
    }
    Some(match ch {
        '\u{3AC}' => '\u{391}',
        '\u{3AD}' => '\u{395}',
        '\u{3AE}' => '\u{397}',
        '\u{3AF}' => '\u{399}',
        '\u{3CC}' => '\u{39F}',
        '\u{3CD}' => '\u{3A5}',
        '\u{3CE}' => '\u{3A9}',
        _ => return None,
    })
}

/// Whether `ch` is in Unicode's Greek and Coptic block (monotonic Greek).
fn is_greek(ch: char) -> bool {
    matches!(ch, '\u{370}'..='\u{3FF}')
}

/// Whether `ch` is in Unicode's Greek Extended block (polytonic Greek), whose letters Word
/// does not capitalize in capitals or small capitals: it draws ἄ ῆ ὦ ἄλλος as ἄ ῆ ὦ ἄΛΛΟΣ
/// in either (`E-greek-caps`, cases 12 and 13, with the document's en-US; #733). That it
/// leaves every letter of the block so, those with an oxia that Unicode takes for the
/// tonos included, and in every language, is a hypothesis.
fn polytonic(ch: char) -> bool {
    matches!(ch, '\u{1F00}'..='\u{1FFF}')
}

/// The script of each character, with characters common to scripts and inherited ones
/// taking the script of the text around them: the one before, or at the start the one
/// after.
fn resolve_scripts(placed: &[Placed]) -> Vec<Script> {
    let neutral =
        |script: Script| matches!(script, Script::Common | Script::Inherited | Script::Unknown);
    let mut scripts: Vec<Script> = placed.iter().map(|p| p.script).collect();
    let mut previous = None;
    for script in &mut scripts {
        if neutral(*script) {
            if let Some(previous) = previous {
                *script = previous;
            }
        } else {
            previous = Some(*script);
        }
    }
    let mut next = None;
    for script in scripts.iter_mut().rev() {
        if neutral(*script) {
            if let Some(next) = next {
                *script = next;
            }
        } else {
            next = Some(*script);
        }
    }
    scripts
}

/// The ISO 15924 code of a script; `Zyyy` for common characters.
fn iso15924(script: Script) -> [u8; 4] {
    let mut code = *b"Zyyy";
    if let Some(name) = script.short_name().as_bytes().get(..4) {
        code.copy_from_slice(name);
    }
    code
}

/// Shapes the text runs of `itemized`, in order: one shaped run per [`Item::Text`],
/// `None` for a run without a face. What could not be shaped as the face asks is
/// reported once per face.
pub(crate) fn shape_runs(
    document: &Document,
    itemized: &Itemized,
    fonts: &mut Fonts<'_>,
    shaper: &mut Shaper,
    location: &Location,
) -> Vec<Option<Arc<ShapedRun>>> {
    let mut shaped = Vec::new();
    for item in &itemized.items {
        let Item::Text(run) = item else {
            continue;
        };
        let face = run.face.and_then(|id| fonts.face(id));
        let Some(face) = face else {
            shaped.push(None);
            continue;
        };
        let style = document.run_style(run.style).cloned().unwrap_or_default();
        let request = request(run, &style);
        let text = itemized.text.get(run.range.clone()).unwrap_or_default();
        let result = shaper.shape(&face, text, &request);
        report_shaped(fonts, &face, &result, location);
        shaped.push(Some(result));
    }
    shaped
}

/// What a run of `style` asks the shaper for: the features of its formatting at the size
/// the formatting gives, its script unless it has only common characters, its language.
pub(crate) fn request(run: &TextRun, style: &RunStyle) -> ShapeRequest {
    ShapeRequest {
        features: Features::of(style, run.formatted_size),
        script: Some(run.script).filter(|code| code != b"Zyyy"),
        language: run.language.clone(),
    }
}

/// Reports what [`report_shaping`] reports of `result`, text shaped in `face`.
pub(crate) fn report_shaped(
    fonts: &mut Fonts<'_>,
    face: &ShapingFace,
    result: &ShapedRun,
    location: &Location,
) {
    let name = face.face().names().family().unwrap_or("a font").to_owned();
    report_shaping(fonts, result, &name, location);
}

/// Reports, once per face, a run shaped without the face's layout tables or with glyphs
/// the tables name but the face lacks.
fn report_shaping(fonts: &mut Fonts<'_>, result: &ShapedRun, name: &str, location: &Location) {
    let without = "drawn without kerning, ligatures or mark positioning";
    let message = match result.nominal() {
        Some(Nominal::Tables) => Some(format!(
            "the layout tables of \"{name}\" cannot be used; its text is {without}"
        )),
        Some(Nominal::FaceWork) => Some(format!(
            "shaping text in \"{name}\" takes more work than the layout allows for the \
             length of the text; its text is {without}"
        )),
        Some(Nominal::DocumentWork) => Some(format!(
            "shaping the document's text has taken more work than the layout allows for its \
             length; the text in \"{name}\" after that point is {without}"
        )),
        None => None,
    };
    if let Some(message) = message {
        fonts.report_once(ReportKind::FeatureUnsupported, location, message);
    }
    if result.replaced_glyphs() > 0 {
        fonts.report_once(
            ReportKind::GlyphMissing,
            location,
            format!(
                "the layout tables of \"{name}\" name glyphs it does not have; the \
                     missing-glyph shape is drawn instead"
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use officewright_font::FontBook;

    use super::*;
    use crate::ir::{BreakClear, Field, FieldKind, FontDescription, Language, RunFonts};
    use crate::report::LayoutReport;
    use crate::testing::{
        book, minimal, renamed, with_damaged_glyph, with_family, with_ideograph, with_soft_hyphen,
    };

    const TEST: &str = "Officewright Test";

    /// The test font without a glyph for Á, under another family name: its cmap maps
    /// each character by an idDelta, and Á's now leads to glyph 0, "not mapped".
    fn without_a_acute(family: &str) -> Vec<u8> {
        let font = minimal();
        let delta = |glyph: u16, code: u16| glyph.wrapping_sub(code).to_be_bytes();
        let from = [
            delta(1, 0x20),
            delta(2, 0x41),
            delta(3, 0xB4),
            delta(4, 0xC1),
        ]
        .concat();
        let to = [
            delta(1, 0x20),
            delta(2, 0x41),
            delta(3, 0xB4),
            delta(0, 0xC1),
        ]
        .concat();
        let at = font
            .windows(from.len())
            .position(|w| w == from)
            .expect("the deltas");
        let mut font = font;
        font[at..at + to.len()].copy_from_slice(&to);
        renamed(font, family)
    }

    struct Setup {
        book: FontBook,
        document: Document,
    }

    impl Setup {
        fn new(fonts: Vec<Vec<u8>>) -> Self {
            Self {
                book: book(fonts),
                document: Document::default(),
            }
        }

        fn style(&mut self, style: RunStyle) -> RunStyleId {
            self.document.add_run_style(style)
        }

        fn run(&self, inlines: &[Inline]) -> (Itemized, LayoutReport, Vec<String>) {
            let mut fonts = Fonts::for_document(&self.book, &self.document);
            let itemized = itemize(&self.document, inlines, &mut fonts, &Location::default());
            let families = itemized
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Text(run) => Some(run.face.map_or_else(String::new, |id| {
                        self.book
                            .face(id)
                            .and_then(|face| face.names().family())
                            .unwrap_or_default()
                            .to_owned()
                    })),
                    _ => None,
                })
                .collect();
            (itemized, fonts.into_report(), families)
        }
    }

    fn plain(family: &str) -> RunStyle {
        RunStyle::default().with_fonts(RunFonts::new(family))
    }

    fn runs(itemized: &Itemized) -> Vec<(&str, &str, f64)> {
        itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(run) => Some((
                    itemized.text.get(run.range.clone()).unwrap(),
                    itemized.source.get(run.source.clone()).unwrap(),
                    run.size.0,
                )),
                _ => None,
            })
            .collect()
    }

    fn messages(report: &LayoutReport) -> Vec<(ReportKind, &str)> {
        report
            .iter()
            .map(|entry| (entry.kind(), entry.message()))
            .collect()
    }

    #[test]
    fn cuts_runs_where_the_formatting_changes() {
        let mut setup = Setup::new(vec![minimal()]);
        let regular = setup.style(plain(TEST));
        let bold = setup.style(plain(TEST).with_bold(true).with_size(Pt(12.0)));
        let (itemized, report, families) = setup.run(&[
            Inline::text("A A", regular),
            Inline::text("A\u{C1}", bold),
            Inline::text("A", bold),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A A", "A A", 10.0), ("A\u{C1}A", "A\u{C1}A", 12.0)]
        );
        assert_eq!(families, [TEST, TEST]);
        let Some(Item::Text(bold_run)) = itemized.items.get(1) else {
            panic!("{itemized:?}");
        };
        // The book has no bold face: bold is synthetic.
        assert!(bold_run.synthetic_bold && !bold_run.synthetic_italic);
        assert_eq!(bold_run.script, *b"Latn");
        assert_eq!(
            messages(&report),
            [(
                ReportKind::FontSubstituted,
                "\"Officewright Test\" bold → \"Officewright Test\" with synthetic bold"
            )]
        );
    }

    #[test]
    fn draws_capitals_and_small_capitals_which_stand_for_the_capitals_drawn() {
        let mut setup = Setup::new(vec![minimal()]);
        let caps = setup.style(plain(TEST).with_caps(true));
        let small = setup.style(plain(TEST).with_small_caps(true));
        // Capitals stand for the capitals drawn in the PDF's text, as in Word's (#768).
        let (itemized, _, _) = setup.run(&[Inline::text("\u{E1}a", caps)]);
        assert_eq!(runs(&itemized), [("\u{C1}A", "\u{C1}A", 10.0)]);
        // Small capitals: capitals stay, lowercase letters become smaller capitals, which
        // stand for those capitals in the PDF's text.
        let (itemized, _, _) = setup.run(&[Inline::text("Aa\u{E1}A", small)]);
        assert_eq!(
            runs(&itemized),
            [
                ("A", "A", 10.0),
                ("A\u{C1}", "A\u{C1}", 8.0),
                ("A", "A", 10.0)
            ]
        );
        // Turkish and Azerbaijani capitalize i with its dot; ß becomes two letters.
        let turkish = setup.style(
            plain(TEST)
                .with_caps(true)
                .with_language(Language::default().with_latin(Some("tr-TR".into()))),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("i\u{DF}", turkish)]);
        assert_eq!(itemized.text, "\u{130}SS");
        assert_eq!(itemized.source, "\u{130}SS");
        // In small capitals too.
        let turkish_small = setup.style(
            plain(TEST)
                .with_small_caps(true)
                .with_language(Language::default().with_latin(Some("tr-TR".into()))),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("i\u{DF}", turkish_small)]);
        assert_eq!(itemized.text, "\u{130}SS");
        assert_eq!(itemized.source, "\u{130}SS");
        // Text in a symbol font that is not installed is not capitalized either (#772): small
        // capitals draw the Greek letters its letters stand for, smaller, and they read as
        // the codes of the letters typed, as Word's PDF reads text in a symbol font (#774).
        let symbol_small = setup.style(plain("Symbol").with_small_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("ab", symbol_small)]);
        assert_eq!(
            runs(&itemized),
            [("\u{3B1}\u{3B2}", "\u{F061}\u{F062}", 8.0)]
        );
    }

    /// `style` in the language `tag`.
    fn tagged(style: RunStyle, tag: &str) -> RunStyle {
        style.with_language(Language::default().with_latin(Some(tag.into())))
    }

    #[test]
    fn greek_in_capitals_and_small_capitals_drops_its_tonos_in_greek() {
        // Issue #517: Word draws "Νομικό καθεστώς" in small capitals as "ΝΟΜΙΚΟ ΚΑΘΕΣΤΩΣ"
        // (business/form-ec-state-aid-notification-el, in el-GR), its text too; and
        // Μάιος as ΜΑΙΟΣ with w:lang el-GR (E-greek-caps, cases 06 and 07; #732).
        let mut setup = Setup::new(vec![minimal()]);
        let caps = setup.style(tagged(plain(TEST).with_caps(true), "el-GR"));
        let small = setup.style(tagged(plain(TEST).with_small_caps(true), "el-GR"));
        let drawn = |setup: &mut Setup, text: &str, style| {
            let (itemized, _, _) = setup.run(&[Inline::text(text, style)]);
            (itemized.text, itemized.source)
        };
        let both = |text: &str| (text.to_owned(), text.to_owned());
        assert_eq!(
            drawn(
                &mut setup,
                "\u{39D}\u{3BF}\u{3BC}\u{3B9}\u{3BA}\u{3CC}",
                small
            ),
            both("\u{39D}\u{39F}\u{39C}\u{399}\u{39A}\u{39F}")
        );
        // Each letter with a tonos, the dialytika kept, also where it has a tonos too.
        assert_eq!(
            drawn(
                &mut setup,
                "\u{3AC}\u{3AD}\u{3AE}\u{3AF}\u{3CC}\u{3CD}\u{3CE}\u{390}\u{3B0}\u{3CA}",
                small
            ),
            both("\u{391}\u{395}\u{397}\u{399}\u{39F}\u{3A5}\u{3A9}\u{3AA}\u{3AB}\u{3AA}")
        );
        // A combining tonos after the letter is left out as well.
        assert_eq!(
            drawn(&mut setup, "\u{3BF}\u{301}a", small),
            both("\u{39F}A")
        );
        // In capitals too, composed or not, and the dialytika of a combining dialytika
        // with a tonos is kept: the source is what is drawn (#768).
        assert_eq!(
            drawn(&mut setup, "\u{3CC}\u{3BF}\u{301}\u{3B9}\u{344}", caps),
            both("\u{39F}\u{39F}\u{399}\u{308}")
        );
        // Small capitals leave capitals as they are, with their tonos; Latin keeps its
        // accents.
        assert_eq!(
            drawn(&mut setup, "\u{38C}\u{39F}\u{301}", small),
            both("\u{38C}\u{39F}\u{301}")
        );
        assert_eq!(drawn(&mut setup, "e\u{301}", caps), both("E\u{301}"));
        // The same letters written otherwise are drawn the same: ΐ fully decomposed, and
        // with a combining dialytika and tonos. ό with an oxia is a polytonic letter, which
        // stays as it is (#733).
        assert_eq!(
            drawn(
                &mut setup,
                "\u{3B9}\u{308}\u{301}\u{3B9}\u{344}\u{1F79}",
                small
            ),
            both("\u{399}\u{308}\u{399}\u{308}\u{1F79}")
        );
        // In capitals, a capital typed with its tonos keeps it, composed or not, as small
        // capitals keep it; capitals with small capitals are capitals.
        assert_eq!(
            drawn(&mut setup, "\u{386}\u{391}\u{301}", caps),
            both("\u{386}\u{391}\u{301}")
        );
        let caps_and_small = setup.style(tagged(
            plain(TEST).with_caps(true).with_small_caps(true),
            "el",
        ));
        assert_eq!(
            drawn(&mut setup, "\u{3CC}\u{3BF}\u{301}a", caps_and_small),
            both("\u{39F}\u{39F}A")
        );
    }

    #[test]
    fn greek_in_capitals_and_small_capitals_keeps_its_tonos_in_other_languages() {
        // #732: with en-US, Word draws άέήίόύώ ΐΰ ϊϋ Μάιος in capitals and small capitals as
        // ΆΈΉΊΌΎΏ ΪΫ ΪΫ ΜΆΙΟΣ, the tonos kept but on ΐ and ΰ (E-greek-caps, cases 01, 02, 09
        // and 10), and keeps a combining tonos (cases 03 and 04). Text without a language
        // is drawn so too. In both the source is what is drawn (#768).
        let mut setup = Setup::new(vec![minimal()]);
        let drawn = |setup: &mut Setup, text: &str, style| {
            let (itemized, _, _) = setup.run(&[Inline::text(text, style)]);
            (itemized.text, itemized.source)
        };
        let both = |text: &str| (text.to_owned(), text.to_owned());
        let typed = "\u{3AC}\u{3AD}\u{3AE}\u{3AF}\u{3CC}\u{3CD}\u{3CE}\u{390}\u{3B0}\u{3CA}\u{3CB}";
        let capitals =
            "\u{386}\u{388}\u{389}\u{38A}\u{38C}\u{38E}\u{38F}\u{3AA}\u{3AB}\u{3AA}\u{3AB}";
        for language in [Some("en-US"), Some("fr"), None] {
            let style = |style: RunStyle| match language {
                Some(tag) => tagged(style, tag),
                None => style,
            };
            for style in [
                style(plain(TEST).with_caps(true)),
                style(plain(TEST).with_small_caps(true)),
            ] {
                let style = setup.style(style);
                assert_eq!(
                    drawn(&mut setup, typed, style),
                    both(capitals),
                    "{language:?}"
                );
                assert_eq!(
                    drawn(&mut setup, "\u{3B1}\u{301}\u{3B9}", style),
                    both("\u{391}\u{301}\u{399}"),
                    "{language:?}"
                );
            }
        }
    }

    #[test]
    fn polytonic_greek_is_not_capitalized_and_small_capitals_draw_it_smaller() {
        // #733: Word draws ἄ ῆ ὦ ἄλλος in capitals and small capitals as ἄ ῆ ὦ ἄΛΛΟΣ, in
        // small capitals the polytonic letters as smaller lower case (E-greek-caps, cases
        // 12 and 13).
        let mut setup = Setup::new(vec![minimal()]);
        // The first and last letters of their block that have capitals are left so too.
        for ch in ['\u{1F00}', '\u{1FF7}'] {
            let caps = setup.style(plain(TEST).with_caps(true));
            let (itemized, _, _) = setup.run(&[Inline::text(ch.to_string(), caps)]);
            assert_eq!(itemized.text, ch.to_string());
        }
        let typed = "\u{1F04} \u{1FC6} \u{1F66} \u{1F04}\u{3BB}\u{3BB}\u{3BF}\u{3C2}";
        let drawn = "\u{1F04} \u{1FC6} \u{1F66} \u{1F04}\u{39B}\u{39B}\u{39F}\u{3A3}";
        for language in ["en-US", "el-GR"] {
            let caps = setup.style(tagged(plain(TEST).with_caps(true), language));
            let (itemized, _, _) = setup.run(&[Inline::text(typed, caps)]);
            assert_eq!(runs(&itemized), [(drawn, drawn, 10.0)], "{language}");
            let small = setup.style(tagged(plain(TEST).with_small_caps(true), language));
            let (itemized, _, _) = setup.run(&[Inline::text(typed, small)]);
            assert_eq!(
                runs(&itemized),
                [
                    ("\u{1F04}", "\u{1F04}", 8.0),
                    (" ", " ", 10.0),
                    ("\u{1FC6}", "\u{1FC6}", 8.0),
                    (" ", " ", 10.0),
                    ("\u{1F66}", "\u{1F66}", 8.0),
                    (" ", " ", 10.0),
                    (
                        "\u{1F04}\u{39B}\u{39B}\u{39F}\u{3A3}",
                        "\u{1F04}\u{39B}\u{39B}\u{39F}\u{3A3}",
                        8.0
                    ),
                ],
                "{language}"
            );
        }
        // Capitals of the block, and its title-case letters, stay as they are too, where
        // Unicode would write ᾈ as two letters.
        let caps = setup.style(plain(TEST).with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("\u{1F0C}\u{1F88}", caps)]);
        assert_eq!(itemized.text, "\u{1F0C}\u{1F88}");
    }

    #[test]
    fn falls_back_to_another_font_of_the_run_then_to_any_font_that_has_the_character() {
        // Lite lacks Á; Zzzz has it and comes first in the book; Test has it too.
        let mut setup = Setup::new(vec![
            renamed(minimal(), "Officewright Zzzz"),
            without_a_acute("Officewright Lite"),
            minimal(),
        ]);
        // The East Asian font of the run is Test: it draws Á before any other font.
        let fonts = RunFonts::new("Officewright Lite").with_east_asia(TEST);
        let own = setup.style(RunStyle::default().with_fonts(fonts));
        let (itemized, report, families) = setup.run(&[Inline::text("A\u{C1}A", own)]);
        assert_eq!(
            runs(&itemized),
            [
                ("A", "A", 10.0),
                ("\u{C1}", "\u{C1}", 10.0),
                ("A", "A", 10.0)
            ]
        );
        assert_eq!(families, ["Officewright Lite", TEST, "Officewright Lite"]);
        // The fallback is reported, once for the family and the font it falls back to.
        assert_eq!(
            messages(&report),
            [(
                ReportKind::FontSubstituted,
                "\"Officewright Lite\" has no glyph for some characters, such as U+00C1 'Á'; \
                 they are drawn in \"Officewright Test\""
            )]
        );
        // No font of the run has it: the book's first font that does.
        let lite = setup.style(plain("Officewright Lite"));
        let (_, report, families) = setup.run(&[Inline::text("\u{C1}\u{C1}", lite)]);
        assert_eq!(families, ["Officewright Zzzz"]);
        assert_eq!(report.len(), 1, "{report:?}");
    }

    #[test]
    fn a_non_breaking_hyphen_stays_in_a_font_that_has_a_hyphen_minus() {
        // Issue #719: Word draws U+2011 of a font without it with the font's hyphen-minus,
        // in the run's font. Zzzz has U+2011 and comes first in the book; Dash has U+002D
        // only; Test has neither, so its U+2011 falls back to Zzzz.
        let mut setup = Setup::new(vec![
            renamed(
                crate::testing::with_non_breaking_hyphen(minimal()),
                "Officewright Zzzz",
            ),
            renamed(crate::testing::with_hyphen(minimal()), "Officewright Dash"),
            minimal(),
        ]);
        let dash = setup.style(plain("Officewright Dash"));
        let (itemized, report, families) = setup.run(&[Inline::text("\u{2011}", dash)]);
        assert_eq!(runs(&itemized), [("\u{2011}", "\u{2011}", 10.0)]);
        assert_eq!(families, ["Officewright Dash"]);
        assert!(report.is_empty(), "{report:?}");
        let test = setup.style(plain(TEST));
        let (_, report, families) = setup.run(&[Inline::text("\u{2011}", test)]);
        assert_eq!(families, ["Officewright Zzzz"]);
        assert_eq!(report.len(), 1, "{report:?}");
        // A font that has U+2011, and a hyphen-minus, but cannot embed its U+2011 falls back
        // to a font that can, as for any character (#217), not to its hyphen-minus.
        let damaged = crate::testing::with_damaged_glyph(
            crate::testing::with_hyphen(crate::testing::with_non_breaking_hyphen(minimal())),
            4,
        );
        let mut setup = Setup::new(vec![
            renamed(
                crate::testing::with_non_breaking_hyphen(minimal()),
                "Officewright Zzzz",
            ),
            renamed(damaged, "Officewright Dmgd"),
        ]);
        let style = setup.style(plain("Officewright Dmgd"));
        let (_, _, families) = setup.run(&[Inline::text("\u{2011}", style)]);
        assert_eq!(families, ["Officewright Zzzz"]);
        // A symbol font with a code 2D falls back too: its code 2D need not be a hyphen.
        let mut setup = Setup::new(vec![
            renamed(
                crate::testing::with_non_breaking_hyphen(minimal()),
                "Officewright Zzzz",
            ),
            renamed(
                crate::testing::with_symbol_hyphen(minimal()),
                "Officewright Symb",
            ),
        ]);
        let style = setup.style(plain("Officewright Symb"));
        let (_, _, families) = setup.run(&[Inline::text("\u{2011}", style)]);
        assert_eq!(families, ["Officewright Zzzz"]);
    }

    #[test]
    fn prefers_a_fallback_of_the_same_style() {
        // Zzzz comes first in the book, but Bold is bold, as the text asks.
        let weight = 700u16.to_be_bytes();
        let mut setup = Setup::new(vec![
            renamed(minimal(), "Officewright Zzzz"),
            crate::testing::patched(renamed(minimal(), "Officewright Bold"), b"OS/2", 4, &weight),
            without_a_acute("Officewright Lite"),
        ]);
        let bold = setup.style(plain("Officewright Lite").with_bold(true));
        let (_, _, families) = setup.run(&[Inline::text("\u{C1}", bold)]);
        assert_eq!(families, ["Officewright Bold"]);
        let regular = setup.style(plain("Officewright Lite"));
        let (_, _, families) = setup.run(&[Inline::text("\u{C1}", regular)]);
        assert_eq!(families, ["Officewright Zzzz"]);
    }

    #[test]
    fn keeps_spaces_the_face_lacks_in_the_face() {
        // The test font has U+0020 only; an em space stays in it, and the shaper gives it
        // a space's width, as it does for spaces a font lacks.
        let mut setup = Setup::new(vec![minimal(), renamed(minimal(), "Officewright Zzzz")]);
        let style = setup.style(plain(TEST));
        let (itemized, report, families) = setup.run(&[Inline::text("A\u{2003}A", style)]);
        assert_eq!(runs(&itemized).len(), 1);
        assert_eq!(families, [TEST]);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn prefers_a_fallback_of_the_same_family_name() {
        let mut setup = Setup::new(vec![
            renamed(minimal(), "Zzzzzzzzzzzz Bold"),
            without_a_acute("Officewright Lite"),
            renamed(minimal(), "Officewright Zzzz"),
        ]);
        let lite = setup.style(plain("Officewright Lite"));
        let (_, _, families) = setup.run(&[Inline::text("\u{C1}", lite)]);
        assert_eq!(families, ["Officewright Zzzz"]);
    }

    #[test]
    fn reports_a_character_no_font_has_and_draws_the_missing_glyph_shape() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let (itemized, report, families) = setup.run(&[Inline::text("AB\u{4E2D}BC", style)]);
        // B, C and 中 stay in the chosen face; 中 is another script. The report counts
        // the characters of each script once.
        assert_eq!(families, [TEST, TEST, TEST]);
        assert_eq!(runs(&itemized).len(), 3);
        assert_eq!(
            messages(&report),
            [
                (
                    ReportKind::GlyphMissing,
                    "no font has 1 character of the Han script, such as U+4E2D '\u{4E2D}'; the \
                     missing-glyph shape is drawn"
                ),
                (
                    ReportKind::GlyphMissing,
                    "no font has 2 characters of the Latin script, such as U+0042 'B'; the \
                     missing-glyph shape is drawn"
                ),
            ]
        );
    }

    /// Each run's text and cell.
    fn cells(itemized: &Itemized) -> Vec<(&str, Option<Cell>)> {
        itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(run) => Some((itemized.text.get(run.range.clone())?, run.cell)),
                _ => None,
            })
            .collect()
    }

    /// Each run's text, cell, and whether it is on lines measured for its font.
    fn lines(itemized: &Itemized) -> Vec<(&str, Option<Cell>, bool)> {
        let runs = itemized.items.iter().filter_map(|item| match item {
            Item::Text(run) => Some(run.line_height.is_some()),
            _ => None,
        });
        let cells = cells(itemized).into_iter();
        cells
            .zip(runs)
            .map(|((text, cell), own)| (text, cell, own))
            .collect()
    }

    #[test]
    fn text_of_an_east_asian_font_with_measured_lines_keeps_its_room_on_them() {
        // Malgun Gothic, which no font table calls East Asian here.
        let malgun = "Malgun Gothic";
        let hani = "Officewright Hani";
        let han = || with_ideograph(renamed(minimal(), hani));
        let sans = || with_family(minimal(), "Liberation Sans");
        let drawn = Some(Cell::Drawn);
        let mut setup = Setup::new(vec![sans()]);
        let style = setup.style(plain(malgun));
        let (itemized, _, _) = setup.run(&[Inline::text("A☐中", style)]);
        let full = Some(Cell::Full);
        assert_eq!(
            lines(&itemized),
            [("A", drawn, true), ("☐", full, true), ("中", full, true)]
        );
        // Drawn by another font, one of the run or not.
        for fonts in [
            RunFonts::new(malgun),
            RunFonts::new(malgun).with_complex_script(hani),
        ] {
            let mut setup = Setup::new(vec![sans(), han()]);
            let style = setup.style(RunStyle::default().with_fonts(fonts));
            let (itemized, report, families) = setup.run(&[Inline::text("中", style)]);
            assert_eq!(families, [hani]);
            assert_eq!(lines(&itemized), [("中", drawn, true)]);
            let messages = messages(&report);
            let names = |family: &str| {
                let entry = format!("on lines as high as those of \"{family}\"");
                messages.iter().any(|(_, message)| message.contains(&entry))
            };
            assert!(names(malgun) && !names("SimSun"), "{messages:?}");
        }
        // White space and a character no font has, where the glyphs of the font that stands in
        // cannot be embedded.
        let damaged = with_damaged_glyph(sans(), 0);
        let mut setup = Setup::new(vec![damaged, han()]);
        let style = setup.style(plain(malgun));
        for (text, cell) in [(" ", drawn), ("文", full)] {
            let (itemized, _, families) = setup.run(&[Inline::text(text, style)]);
            assert_eq!(families, [hani]);
            assert_eq!(lines(&itemized), [(text, cell, true)]);
        }
    }

    #[test]
    fn east_asian_text_of_another_font_is_not_on_the_lines_of_the_font_that_draws_it() {
        // Chinese text in Georgia, by what stands in for the Malgun Gothic of its run, and where
        // no font has it, by the missing-glyph shape of that: Word has it in neither font.
        let fonts = || RunFonts::new("Georgia").with_complex_script("Malgun Gothic");
        let serif = || with_family(minimal(), "Liberation Serif");
        let sans = || with_ideograph(with_family(minimal(), "Liberation Sans"));
        let damaged = with_damaged_glyph(serif(), 0);
        for (serif, text, cell) in [(serif(), "中", Cell::Drawn), (damaged, "文", Cell::Full)] {
            let mut setup = Setup::new(vec![serif, sans()]);
            let style = setup.style(RunStyle::default().with_fonts(fonts()));
            let (itemized, report, families) = setup.run(&[Inline::text(text, style)]);
            assert_eq!(families, ["Liberation Sans"]);
            assert_eq!(lines(&itemized), [(text, Some(cell), false)]);
            let messages = messages(&report);
            let georgia = messages
                .iter()
                .find(|(_, message)| message.starts_with("\"Georgia\" → "))
                .expect("an entry for Georgia");
            let common = "East Asian text on lines as high as those of \"SimSun\"";
            assert!(georgia.1.contains(common), "{messages:?}");
        }
    }

    #[test]
    fn a_missing_east_asian_font_keeps_the_room_of_its_characters() {
        // #893: the check boxes of the EC forms, in MS Gothic, which is not installed.
        // Its text is drawn in the substitute for a font of unknown design.
        let document = |east_asian| {
            let mut setup = Setup::new(vec![with_family(minimal(), "Liberation Serif")]);
            let font = FontDescription::new("MS Gothic").with_east_asian(east_asian);
            setup.document.add_font(font);
            setup
        };
        let mut setup = document(true);
        // The name is compared as Word compares names.
        let style = setup.style(plain(" ms gothic"));
        let (itemized, _, _) = setup.run(&[Inline::text("A☐A", style)]);
        assert_eq!(
            cells(&itemized),
            [
                ("A", Some(Cell::Drawn)),
                ("☐", Some(Cell::Full)),
                ("A", Some(Cell::Drawn))
            ]
        );
        // Symbols of the font (`w:sym`), as text in it.
        let symbols = [
            Inline::symbol("MS Gothic", 0x2610, style),
            Inline::symbol("MS Gothic", 0x0041, style),
        ];
        let (itemized, _, _) = setup.run(&symbols);
        assert_eq!(
            cells(&itemized),
            [("☐", Some(Cell::Full)), ("A", Some(Cell::Drawn))]
        );
        // A font the document does not call East Asian: ☐ has no cell, Chinese text has.
        let mut setup = document(false);
        let style = setup.style(plain("MS Gothic"));
        let (itemized, _, _) = setup.run(&[Inline::text("☐中", style)]);
        assert_eq!(cells(&itemized), [("☐", None), ("中", Some(Cell::Full))]);
        // An installed font that lacks ☐: Word draws it in a font of its own choice.
        let mut setup = Setup::new(vec![minimal()]);
        let font = FontDescription::new(TEST).with_east_asian(true);
        setup.document.add_font(font);
        let style = setup.style(plain(TEST));
        let (itemized, _, _) = setup.run(&[Inline::text("☐", style)]);
        assert_eq!(cells(&itemized), [("☐", None)]);
    }

    #[test]
    fn the_report_says_where_the_east_asian_text_of_a_missing_font_has_the_common_line() {
        // The font table of `contract-zh.docx` does not say that SimHei and SimSun are East
        // Asian: their Chinese text alone is on that line, since only such a font has it.
        let han = "Officewright Hani";
        let mut setup = Setup::new(vec![
            with_family(minimal(), "Liberation Serif"),
            with_ideograph(renamed(minimal(), han)),
        ]);
        let gothic = FontDescription::new("MS Gothic").with_east_asian(true);
        setup.document.add_font(gothic);
        let bold = |family: &str| plain(family).with_bold(true);
        let texts = [
            ("A中", plain("SimHei")),
            ("中", bold("SimSun")),
            // No East Asian text in the regular face.
            ("A", plain("SimSun")),
            // Two characters that no font has, one of them East Asian.
            ("文", plain("FangSong")),
            ("Б", plain("Absent Sans")),
            ("中", plain("MS Gothic")),
            ("中", plain("Georgia")),
            // Installed, and in the report for its missing bold face.
            ("中", bold("Liberation Serif")),
            // Drawn by another font of the run that is installed, with its own line.
            (
                "中",
                RunStyle::default().with_fonts(RunFonts::new("Absent Song").with_high_ansi(han)),
            ),
        ];
        let inlines = texts.map(|(text, style)| Inline::text(text, setup.style(style)));
        let (_, report, _) = setup.run(&inlines);
        let substitutions: Vec<&str> = messages(&report)
            .into_iter()
            .map(|(_, message)| message)
            .filter(|message| message.contains(" → "))
            .collect();
        assert_eq!(
            substitutions,
            [
                "\"SimHei\" → \"Liberation Serif\" (fallback; not installed), East Asian text on \
                 lines as high as those of \"SimSun\" and \"MS Gothic\", with the same baseline",
                "\"SimSun\" bold → \"Liberation Serif\" (fallback; not installed) with synthetic \
                 bold, East Asian text on lines as high as those of \"SimSun\" and \"MS Gothic\", \
                 with the same baseline",
                "\"SimSun\" → \"Liberation Serif\" (fallback; not installed)",
                "\"FangSong\" → \"Liberation Serif\" (fallback; not installed), East Asian text on \
                 lines as high as those of \"SimSun\" and \"MS Gothic\", with the same baseline",
                "\"Absent Sans\" → \"Liberation Serif\" (fallback; not installed)",
                "\"MS Gothic\" → \"Liberation Serif\" (fallback; not installed), on lines as high \
                 as those of \"SimSun\" and \"MS Gothic\", with the same baseline",
                "\"Georgia\" → \"Liberation Serif\" (fallback; metric-compatible substitute \
                 \"Gelasio\" is not installed), \
                 the text it draws on lines as high as those of \"Georgia\", with the same \
                 baseline, East Asian text on lines as high as those of \"SimSun\" and \"MS \
                 Gothic\", with the same baseline",
                "\"Liberation Serif\" bold → \"Liberation Serif\" with synthetic bold",
                "\"Absent Song\" → \"Liberation Serif\" (fallback; not installed)",
            ]
        );
    }

    #[test]
    fn an_east_asian_font_found_by_its_other_name_has_its_own_line() {
        // The document's other name for a font that is not there names one that is, which Word
        // draws the text in: the line is that font's, not the one of a missing font.
        let mut setup = Setup::new(vec![minimal()]);
        for (family, other) in [("Absent Gothic", TEST), ("Absent Song", "Absent Too")] {
            setup.document.add_font(
                FontDescription::new(family)
                    .with_east_asian(true)
                    .with_alternative_name(Some(other.into())),
            );
        }
        let found = setup.style(plain("Absent Gothic"));
        let missing = setup.style(plain("Absent Song"));
        let (itemized, _, _) = setup.run(&[Inline::text("A", found), Inline::text("A", missing)]);
        assert_eq!(cells(&itemized), [("A", None), ("A", Some(Cell::Drawn))]);
    }

    #[test]
    fn east_asian_text_drawn_by_a_substitute_keeps_the_line_of_its_font() {
        let other = "Officewright Hani";
        let han = with_ideograph(renamed(minimal(), other));
        let mut setup = Setup::new(vec![minimal(), han]);
        let style = setup.style(plain(TEST));
        let (itemized, _, families) = setup.run(&[Inline::text("中", style)]);
        assert_eq!(families, [other]);
        assert_eq!(cells(&itemized), [("中", Some(Cell::Drawn))]);
        // A font that maps 中 to a glyph the PDF cannot embed is shaped with that glyph, not
        // with the missing-glyph shape, so nothing is stretched.
        let mut damaged = Setup::new(vec![with_damaged_glyph(with_ideograph(minimal()), 4)]);
        let style = damaged.style(plain(TEST));
        let (itemized, _, _) = damaged.run(&[Inline::text("中", style)]);
        assert_eq!(cells(&itemized), [("中", Some(Cell::Drawn))]);
        // Named by the run and installed, it is a font of Word's too, with its own line.
        let fonts = RunFonts::new(TEST).with_complex_script(other);
        let style = setup.style(RunStyle::default().with_fonts(fonts));
        let (itemized, _, families) = setup.run(&[Inline::text("中", style)]);
        assert_eq!(families, [other]);
        assert_eq!(cells(&itemized), [("中", None)]);
    }

    #[test]
    fn text_of_a_missing_east_asian_font_keeps_its_line_in_whatever_font_draws_it() {
        let gothic = || FontDescription::new("MS Gothic").with_east_asian(true);
        let hani = "Officewright Hani";
        let fonts = || RunFonts::new("MS Gothic").with_complex_script(hani);
        // 中 by an installed font of the run: Word has it in MS Gothic.
        let han = with_ideograph(renamed(minimal(), hani));
        let substitute = with_family(minimal(), "Liberation Serif");
        let mut setup = Setup::new(vec![substitute, han.clone()]);
        setup.document.add_font(gothic());
        let style = setup.style(RunStyle::default().with_fonts(fonts()));
        let (itemized, _, families) = setup.run(&[Inline::text("中", style)]);
        assert_eq!(families, [hani]);
        assert_eq!(cells(&itemized), [("中", Some(Cell::Drawn))]);
        // A space by that font too, since the substitute's glyphs cannot be embedded.
        let substitute = with_damaged_glyph(with_family(minimal(), "Liberation Serif"), 0);
        let mut setup = Setup::new(vec![substitute, han]);
        setup.document.add_font(gothic());
        let style = setup.style(RunStyle::default().with_fonts(fonts()));
        let (itemized, _, families) = setup.run(&[Inline::text(" ", style)]);
        assert_eq!(families, [hani]);
        assert_eq!(cells(&itemized), [(" ", Some(Cell::Drawn))]);
    }

    #[test]
    fn draws_symbols_of_missing_symbol_fonts_as_unicode() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let symbol_text = setup.style(plain("Symbol"));
        let (itemized, report, _) = setup.run(&[
            Inline::symbol("Wingdings", 0xF0A7, style),
            Inline::symbol("Symbol", 0xF0B7, style),
            Inline::text("a", symbol_text),
            Inline::symbol("Wingdings", 0xF041, style),
        ]);
        assert_eq!(itemized.text, "\u{25AA}\u{2022}\u{3B1}\u{F041}");
        // The PDF's text is Word's (#774): the bullets as its tables read them, the letter
        // as the code it is drawn with in Symbol, a code of no table as it is.
        assert_eq!(itemized.source, "\u{25AA}\u{2022}\u{F061}\u{F041}");
        let kinds: Vec<_> = messages(&report);
        assert!(kinds.contains(&(
            ReportKind::FontSubstituted,
            "\"Wingdings\" is not installed: its symbols are drawn as the Unicode characters they stand for"
        )), "{kinds:?}");
        assert!(
            kinds.contains(&(
                ReportKind::GlyphMissing,
                "symbol F041 of \"Wingdings\" cannot be drawn: the font is not installed"
            )),
            "{kinds:?}"
        );
    }

    #[test]
    fn superscripts_and_subscripts_of_a_face_without_a_size_are_drawn_at_65_percent() {
        // Word's references of `E-superscript-sizes.docx` and `E-superscript.docx` draw them
        // at these sizes, written to its PDFs on its grid of 0.12 pt: 5.04, 6.0, 6.48, 6.96,
        // 8.04, 10.56, 12.96, 15.48, 23.52 and 30.96 (#309).
        use crate::ir::VerticalPosition;
        let cases = [
            (8.0, 5.0),
            (9.0, 6.0),
            (10.0, 6.5),
            (11.0, 7.0),
            (12.0, 8.0),
            (16.0, 10.5),
            (20.0, 13.0),
            (24.0, 15.5),
            (36.0, 23.5),
            (48.0, 31.0),
        ];
        for vertical in [VerticalPosition::Superscript, VerticalPosition::Subscript] {
            let style = RunStyle::default().with_vertical(vertical);
            for (size, drawn) in cases {
                assert_eq!(
                    drawn_size(&style, Pt(size), false, None),
                    Pt(drawn),
                    "{vertical:?} {size}"
                );
            }
            // A size that rounds to nothing keeps its fraction.
            assert_eq!(
                drawn_size(&style, Pt(0.2), false, None),
                Pt(0.2 * SUPERSCRIPT_SCALE)
            );
        }
        assert_eq!(
            drawn_size(&RunStyle::default(), Pt(11.0), false, None),
            Pt(11.0)
        );
    }

    #[test]
    fn superscripts_and_subscripts_take_size_and_offset_from_their_own_fields() {
        use crate::ir::VerticalPosition::{Baseline, Subscript, Superscript};
        use crate::testing::{face, patched};
        // The test font's OS/2 table, 1000 units per em, with ySubscriptYSize,
        // ySubscriptYOffset, ySuperscriptYSize and ySuperscriptYOffset as given.
        let with = |values: [i16; 4]| {
            let fields = [12, 16, 20, 24].into_iter().zip(values);
            face(fields.fold(minimal(), |font, (offset, value)| {
                patched(font, b"OS/2", offset, &value.to_be_bytes())
            }))
        };
        let drawn = |face: &FontFace, vertical| {
            let style = RunStyle::default().with_vertical(vertical);
            drawn_size(&style, Pt(20.0), false, Some(face)).0
        };
        let own = with([500, 100, 700, 300]);
        assert_eq!(
            (drawn(&own, Subscript), drawn(&own, Superscript)),
            (10.0, 14.0)
        );
        assert_eq!(drawn(&own, Baseline), 20.0);
        assert_eq!(script_offset(Subscript, &own, 20.0), Some(2.0));
        assert_eq!(script_offset(Superscript, &own, 20.0), Some(6.0));
        assert_eq!(script_offset(Baseline, &own, 20.0), None);
        // As large as the text is a size; nothing, less and more are none, and 65 % is
        // taken. An offset of nothing or less is none.
        let whole = with([1000, 1, 1000, 1]);
        assert_eq!(
            (drawn(&whole, Subscript), drawn(&whole, Superscript)),
            (20.0, 20.0)
        );
        for size in [0, -600, 1001, i16::MIN, i16::MAX] {
            let odd = with([size, 0, size, -350]);
            assert_eq!(
                (drawn(&odd, Subscript), drawn(&odd, Superscript)),
                (13.0, 13.0),
                "{size}"
            );
            assert_eq!(script_offset(Subscript, &odd, 20.0), None);
            assert_eq!(script_offset(Superscript, &odd, 20.0), None);
        }
    }

    #[test]
    fn small_capitals_are_drawn_at_80_percent_rounded_to_a_half_point() {
        // Word's references of `E-smallcaps-12.docx`, `-14.docx` and `-15.docx` draw
        // "hamburg" in small capitals at these sizes, in Liberation Sans, Carlito and Noto
        // Sans alike: its width over that of "HAMBURG" typed in capitals (#767).
        let cases = [
            (9.0, 7.0),
            (10.5, 8.5),
            (11.0, 9.0),
            (13.0, 10.5),
            (21.0, 17.0),
            (40.0, 32.0),
            (72.0, 57.5),
        ];
        let style = RunStyle::default().with_small_caps(true);
        for (size, drawn) in cases {
            assert_eq!(
                drawn_size(&style, Pt(size), true, None),
                Pt(drawn),
                "{size}"
            );
            // The capitals typed keep the size.
            assert_eq!(
                drawn_size(&style, Pt(size), false, None),
                Pt(size),
                "{size}"
            );
        }
        // A size that rounds to nothing keeps its fraction.
        assert_eq!(
            drawn_size(&style, Pt(0.2), true, None),
            Pt(0.2 * SMALL_CAPS_SCALE)
        );
        // In a superscript, the size of small capitals, rounded, is scaled and rounded
        // again: at 11 pt, 9, then 5.85 rounded to 6, where 11 × 0.8 × 0.65 = 5.72 would
        // round to 5.5 (a hypothesis until a Word render).
        let superscript = style.with_vertical(crate::ir::VerticalPosition::Superscript);
        assert_eq!(drawn_size(&superscript, Pt(11.0), true, None), Pt(6.0));
        // So it is with the size a face recommends, 0.6 in the test font: 9, then 5.4 rounded
        // to 5.5, where 0.6 of the full size would round to 6.5.
        let face = crate::testing::face(minimal());
        let drawn = drawn_size(&superscript, Pt(11.0), true, Some(&face));
        assert_eq!(drawn, Pt(5.5));
    }

    #[test]
    fn keeps_marks_and_joiners_with_the_character_before_them() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let other = setup.style(plain(TEST).with_size(Pt(20.0)));
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::text("\u{301}\u{200D}", other),
            Inline::text("A", other),
        ]);
        assert_eq!(
            runs(&itemized),
            [
                ("A\u{301}\u{200D}", "A\u{301}\u{200D}", 10.0),
                ("A", "A", 20.0)
            ]
        );
    }

    #[test]
    fn a_soft_hyphen_of_the_same_run_style_stays_in_the_fallback_face_before_it() {
        // Lite lacks Á, which Zzzz draws; the soft hyphen after it goes with it.
        let mut setup = Setup::new(vec![
            renamed(minimal(), "Officewright Zzzz"),
            without_a_acute("Officewright Lite"),
        ]);
        let lite = setup.style(plain("Officewright Lite"));
        let (itemized, _, families) = setup.run(&[
            Inline::text("\u{C1}", lite),
            Inline::soft_hyphen(lite),
            Inline::text("A", lite),
        ]);
        assert_eq!(
            runs(&itemized),
            [("\u{C1}\u{AD}", "\u{C1}\u{AD}", 10.0), ("A", "A", 10.0)]
        );
        assert_eq!(families, ["Officewright Zzzz", "Officewright Lite"]);
    }

    #[test]
    fn keeps_a_soft_hyphen_with_the_character_before_it_only_in_the_same_run_style() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let other = setup.style(plain(TEST).with_size(Pt(20.0)));
        // Of the style of the A before it: in its run.
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::soft_hyphen(style),
            Inline::text("A", other),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A\u{AD}", "A\u{AD}", 10.0), ("A", "A", 20.0)]
        );
        // Of another style, after a mark that goes with the A: in its own size, as Word
        // draws the hyphen of E-soft-hyphen-font, and here with the A after it.
        let (itemized, _, _) = setup.run(&[
            Inline::text("A\u{301}", style),
            Inline::soft_hyphen(other),
            Inline::text("A", other),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A\u{301}", "A\u{301}", 10.0), ("\u{AD}A", "\u{AD}A", 20.0)]
        );
    }

    #[test]
    fn cuts_runs_where_the_script_changes_and_gives_neutral_characters_to_their_neighbours() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let (itemized, _, _) = setup.run(&[Inline::text("- A, \u{3B1}\u{3B2} A", style)]);
        let scripts: Vec<(&str, [u8; 4])> = itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(run) => {
                    Some((itemized.text.get(run.range.clone()).unwrap(), run.script))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            scripts,
            [
                ("- A, ", *b"Latn"),
                ("\u{3B1}\u{3B2} ", *b"Grek"),
                ("A", *b"Latn")
            ]
        );
        let (itemized, _, _) = setup.run(&[Inline::text("12 - 3", style)]);
        let Some(Item::Text(run)) = itemized.items.first() else {
            panic!("{itemized:?}");
        };
        assert_eq!(run.script, *b"Zyyy");
    }

    #[test]
    fn cuts_long_runs_after_a_space() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let text = "AA ".repeat(2000);
        let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
        let runs = runs(&itemized);
        assert_eq!(
            runs.len(),
            2,
            "{:?}",
            runs.iter().map(|r| r.0.len()).collect::<Vec<_>>()
        );
        assert!(runs.iter().all(|run| run.0.len() <= MAX_RUN_BYTES));
        assert!(runs[0].0.ends_with(' '));
        assert_eq!(runs.iter().map(|run| run.0).collect::<String>(), text);
        // Without a space, at the limit.
        let text = "A".repeat(5000);
        let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
        let lengths: Vec<usize> = super::tests::runs(&itemized)
            .iter()
            .map(|run| run.0.len())
            .collect();
        assert_eq!(lengths, [4096, 904]);
    }

    #[test]
    fn keeps_the_pieces_that_are_not_text_in_order() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let field = Field::new(FieldKind::Other("DATE".into()), style)
            .with_result([Inline::text("A", style)]);
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::tab(style),
            Inline::Field(field),
            Inline::line_break(BreakClear::None, style),
            Inline::no_break_hyphen(style),
        ]);
        assert_eq!(itemized.items.len(), 5, "{itemized:?}");
        assert!(matches!(itemized.items[0], Item::Text(_)));
        assert_eq!(itemized.items[1], Item::Tab(style));
        assert!(matches!(itemized.items[2], Item::Text(_)));
        assert!(matches!(
            itemized.items[3],
            Item::Break(BreakKind::Line(BreakClear::None), _)
        ));
        assert_eq!(itemized.text, "AA\u{2011}");
    }

    #[test]
    fn complex_script_text_takes_its_own_size_and_style() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(
            plain(TEST)
                .with_complex_script(true)
                .with_size(Pt(10.0))
                .with_size_complex_script(Pt(14.0))
                .with_bold_complex_script(true)
                .with_language(Language::default().with_bidi(Some("ar-SA".into()))),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("A", style)]);
        let Some(Item::Text(run)) = itemized.items.first() else {
            panic!("{itemized:?}");
        };
        assert_eq!(run.size, Pt(14.0));
        assert!(run.synthetic_bold);
        assert_eq!(run.language.as_deref(), Some("ar-SA"));
    }

    #[test]
    fn shapes_each_run_with_the_features_its_formatting_asks_for() {
        let mut setup = Setup::new(vec![minimal()]);
        let kerned = setup.style(
            plain(TEST)
                .with_size(Pt(14.0))
                .with_kern_min(Some(Pt(12.0))),
        );
        let unkerned = setup.style(
            plain(TEST)
                .with_size(Pt(10.0))
                .with_kern_min(Some(Pt(12.0))),
        );
        let inlines = [Inline::text("A\u{C1}", kerned), Inline::text("A", unkerned)];
        let mut fonts = Fonts::new(&setup.book);
        let itemized = itemize(&setup.document, &inlines, &mut fonts, &Location::default());
        let mut shaper = Shaper::new();
        let shaped = shape_runs(
            &setup.document,
            &itemized,
            &mut fonts,
            &mut shaper,
            &Location::default(),
        );
        let ids: Vec<Vec<u16>> = shaped
            .iter()
            .map(|run| {
                run.as_ref()
                    .unwrap()
                    .glyphs()
                    .iter()
                    .map(|g| g.glyph.to_u16())
                    .collect()
            })
            .collect();
        assert_eq!(ids, [vec![2, 4], vec![2]]);
        assert!(Features::of(setup.document.run_style(kerned).unwrap(), Pt(14.0)).kerning);
        assert!(!Features::of(setup.document.run_style(unkerned).unwrap(), Pt(10.0)).kerning);
        assert!(!Features::of(&plain(TEST), Pt(72.0)).kerning);
    }

    fn first_run(itemized: &Itemized) -> &TextRun {
        match itemized.items.first() {
            Some(Item::Text(run)) => run,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_fallback_face_draws_bold_and_italic_it_lacks_synthetically() {
        let mut setup = Setup::new(vec![
            without_a_acute("Officewright Lite"),
            renamed(minimal(), "Officewright Zzzz"),
        ]);
        let bold = setup.style(plain("Officewright Lite").with_bold(true).with_italic(true));
        let (itemized, _, families) = setup.run(&[Inline::text("\u{C1}", bold)]);
        assert_eq!(families, ["Officewright Zzzz"]);
        let run = first_run(&itemized);
        assert!(run.synthetic_bold && run.synthetic_italic, "{run:?}");
        // A face of the asked style draws it as it is.
        let mut setup = Setup::new(vec![
            without_a_acute("Officewright Lite"),
            crate::testing::italic(renamed(minimal(), "Officewright Zzzz")),
        ]);
        let italic = setup.style(plain("Officewright Lite").with_italic(true));
        let (itemized, _, _) = setup.run(&[Inline::text("\u{C1}", italic)]);
        assert!(!first_run(&itemized).synthetic_italic);
    }

    #[test]
    fn prefers_the_same_style_over_the_same_family_name() {
        // Zzzz shares the family's first word but is upright; the other is italic.
        let mut setup = Setup::new(vec![
            renamed(minimal(), "Officewright Zzzz"),
            crate::testing::italic(renamed(minimal(), "Zzzzzzzzzzzzz Ita")),
            without_a_acute("Officewright Lite"),
        ]);
        let italic = setup.style(plain("Officewright Lite").with_italic(true));
        let (_, _, families) = setup.run(&[Inline::text("\u{C1}", italic)]);
        assert_eq!(families, ["Zzzzzzzzzzzzz Ita"]);
    }

    #[test]
    fn gives_objects_in_field_results_their_path() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let note = setup
            .document
            .add_note(crate::ir::Note::new(crate::ir::NoteKind::Footnote, []));
        let inner = Field::new(FieldKind::Other("REF".into()), style).with_result([
            Inline::text("A", style),
            Inline::note_reference(note, false, style),
        ]);
        let outer =
            Field::new(FieldKind::Other("IF".into()), style).with_result([Inline::Field(inner)]);
        let (itemized, _, _) = setup.run(&[
            Inline::note_reference(note, false, style),
            Inline::text("A", style),
            Inline::Field(outer),
        ]);
        let paths: Vec<&InlinePath> = itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::NoteReference(path, _) => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(paths, [&vec![0], &vec![2, 0, 1]]);
    }

    #[test]
    fn cuts_long_runs_only_where_a_cluster_starts() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        // e and a combining acute, 3 bytes, with no space: the cut must not start a run
        // with the mark.
        let text = "e\u{301}".repeat(2000);
        let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
        let pieces = runs(&itemized);
        assert!(pieces.len() > 1);
        for (text, _, _) in &pieces {
            assert!(text.len() <= MAX_RUN_BYTES);
            assert!(!text.starts_with('\u{301}'));
        }
        // ß drawn as SS in capitals: each S stands for itself, so a run may end between
        // them, and the runs' source does not overlap.
        let caps = setup.style(plain(TEST).with_caps(true));
        // An A first, so that the limit falls between the two S of one ß.
        let text = format!("A{}", "\u{DF}".repeat(3000));
        let (itemized, _, _) = setup.run(&[Inline::text(&text, caps)]);
        let mut end = 0;
        for item in &itemized.items {
            let Item::Text(run) = item else { continue };
            assert_eq!(run.source.start, end, "{run:?}");
            end = run.source.end;
            assert_eq!(run.range.len(), run.source.len());
            assert!(run.sources.is_empty(), "{run:?}");
        }
        assert_eq!(end, itemized.source.len());
    }

    #[test]
    fn keeps_marks_with_a_combining_class_and_bidi_controls_with_their_base() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let other = setup.style(plain(TEST).with_size(Pt(20.0)));
        // A Hebrew point (class 10) is of the Hebrew script, not Inherited.
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::text("\u{5B0}\u{202A}", other),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A\u{5B0}\u{202A}", "A\u{5B0}\u{202A}", 10.0)]
        );
    }

    #[test]
    fn keeps_installed_symbol_fonts() {
        // A font named Symbol that has A (U+0041), but not U+F041 or U+F0B7.
        let symbol = crate::testing::with_family(minimal(), "Symbol");
        let mut setup = Setup::new(vec![minimal(), symbol]);
        let style = setup.style(plain(TEST));
        let symbol_text = setup.style(plain("Symbol"));
        let (itemized, report, families) = setup.run(&[
            Inline::text("A", symbol_text),
            Inline::symbol("Symbol", 0x0041, style),
        ]);
        // Text and the symbol code stay A, drawn in the installed Symbol.
        assert_eq!(itemized.text, "AA");
        assert_eq!(families, ["Symbol", "Symbol"]);
        assert!(report.is_empty(), "{report:?}");
        let (_, report, _) = setup.run(&[Inline::symbol("Symbol", 0xF0B7, style)]);
        assert_eq!(
            messages(&report),
            [(
                ReportKind::GlyphMissing,
                "symbol F0B7 of \"Symbol\" cannot be drawn: the font has no such symbol"
            )]
        );
    }

    #[test]
    fn a_superscript_symbol_is_drawn_at_the_size_of_the_font_that_draws_it() {
        use crate::testing::{
            patched, with_family, with_hyphen, with_non_breaking_hyphen, with_period,
        };
        // The installed Symbol, which has A but not U+F0B7, recommends superscripts of half
        // the text's size, the test font of 0.6 of it: a symbol the font has, one it lacks,
        // and one of a font that is not installed, a period drawn from the test font.
        let half = patched(minimal(), b"OS/2", 20, &500i16.to_be_bytes());
        let size_of = |fonts: Vec<Vec<u8>>, font: &str, code: u16| {
            let mut setup = Setup::new(fonts);
            let style = plain(TEST).with_size(Pt(20.0));
            let style = setup.style(style.with_vertical(VerticalPosition::Superscript));
            let (itemized, _, _) = setup.run(&[Inline::symbol(font, code, style)]);
            let runs = runs(&itemized);
            runs.iter()
                .map(|(text, _, size)| ((*text).to_owned(), *size))
                .collect::<Vec<_>>()
        };
        let size = |fonts, code| size_of(fonts, "Symbol", code);
        let installed = || vec![minimal(), with_family(half.clone(), "Symbol")];
        assert_eq!(size(installed(), 0x0041), [("A".to_owned(), 10.0)]);
        assert_eq!(size(installed(), 0xF0B7), [("\u{F0B7}".to_owned(), 10.0)]);
        // One of the families that stand in for a font that is not installed.
        let missing = vec![with_family(with_period(minimal()), "Liberation Sans")];
        assert_eq!(size(missing, 0xF02E), [(".".to_owned(), 12.0)]);
        // That family lacks the period here, and a third font draws it, at its own size.
        let elsewhere = vec![
            with_family(minimal(), "Liberation Sans"),
            with_family(with_period(half.clone()), "Officewright Zzzz"),
        ];
        assert_eq!(size(elsewhere, 0xF02E), [(".".to_owned(), 10.0)]);
        // The same for a font that is no symbol font: its symbol 00AD, a hyphen (#734), in
        // that font and in another one, and a code in the font that stands in for Arial and
        // in a third one, which has the period that font lacks.
        let hyphen = vec![
            minimal(),
            renamed(with_hyphen(half.clone()), "Officewright Hyph"),
        ];
        let drawn = |text: &str| [(text.to_owned(), 10.0)];
        assert_eq!(
            size_of(hyphen, "Officewright Hyph", 0x00AD),
            drawn("\u{2011}")
        );
        let other = vec![
            minimal(),
            renamed(with_non_breaking_hyphen(half.clone()), "Officewright Nobr"),
        ];
        assert_eq!(size_of(other, TEST, 0x00AD), drawn("\u{2011}"));
        let stand_in = vec![minimal(), with_family(half.clone(), "Liberation Sans")];
        assert_eq!(size_of(stand_in, "Arial", 0x0041), drawn("A"));
        let third = vec![
            with_family(minimal(), "Liberation Sans"),
            with_family(with_period(half), "Officewright Zzzz"),
        ];
        assert_eq!(size_of(third, "Arial", 0x002E), drawn("."));
    }

    #[test]
    fn a_superscript_character_is_drawn_at_the_size_of_the_fallback_face_that_draws_it() {
        use crate::testing::{patched, with_period};
        // The test font recommends superscripts of 0.6 of the text's size and has no period;
        // the font that has it recommends half.
        let half = patched(minimal(), b"OS/2", 20, &500i16.to_be_bytes());
        let mut setup = Setup::new(vec![
            minimal(),
            renamed(with_period(half), "Officewright Zzzz"),
        ]);
        let style = plain(TEST).with_size(Pt(20.0));
        let style = setup.style(style.with_vertical(VerticalPosition::Superscript));
        let (itemized, _, families) = setup.run(&[Inline::text("A.", style)]);
        assert_eq!(families, [TEST, "Officewright Zzzz"]);
        assert_eq!(runs(&itemized), [("A", "A", 12.0), (".", ".", 10.0)]);
    }

    #[test]
    fn a_symbol_00ad_of_a_font_that_is_no_symbol_font_is_a_hyphen_no_line_ends_at() {
        use crate::breaks::{BreakMap, Opportunity};
        use crate::testing::{with_hyphen, with_low_symbol_cmap, with_non_breaking_hyphen};
        // #734: Word draws symbol 00AD of Noto Sans between Calibri as a hyphen in Noto
        // Sans, ends no line at it, and its PDF's text has a hyphen-minus there
        // (`E-sym-plain-font`, cases 06 and 07). Hyph is no symbol font and has a
        // hyphen-minus: its symbol 00AD is a non-breaking hyphen, which the shaper draws with
        // that, in its own run, font and size, whose text is a hyphen-minus.
        let hyph = renamed(with_hyphen(minimal()), "Officewright Hyph");
        let nobr = renamed(with_non_breaking_hyphen(minimal()), "Officewright Nobr");
        let mut setup = Setup::new(vec![minimal(), hyph, nobr]);
        let style = setup.style(plain(TEST));
        let other = setup.style(plain(TEST).with_size(Pt(20.0)));
        let (itemized, report, families) = setup.run(&[
            Inline::text("A", style),
            Inline::symbol("Officewright Hyph", 0x00AD, other),
            Inline::text("A", style),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A", "A", 10.0), ("\u{2011}", "-", 20.0), ("A", "A", 10.0)]
        );
        assert_eq!(families, [TEST, "Officewright Hyph", TEST]);
        assert!(report.is_empty(), "{report:?}");
        // No line may end before it or after it.
        let breaks = BreakMap::new(&itemized.text, true);
        assert_eq!(
            breaks.all(),
            [(itemized.text.len(), Opportunity::Mandatory)]
        );
        // With no character before it, the same.
        let (itemized, _, families) = setup.run(&[
            Inline::symbol("Officewright Hyph", 0x00AD, other),
            Inline::text("A", style),
        ]);
        assert_eq!(runs(&itemized), [("\u{2011}", "-", 20.0), ("A", "A", 10.0)]);
        assert_eq!(families, ["Officewright Hyph", TEST]);
        // For a font with neither hyphen, one with a non-breaking hyphen draws it, as text.
        let (itemized, _, families) = setup.run(&[
            Inline::text("A", style),
            Inline::symbol(TEST, 0x00AD, other),
        ]);
        assert_eq!(runs(&itemized), [("A", "A", 10.0), ("\u{2011}", "-", 20.0)]);
        assert_eq!(families, [TEST, "Officewright Nobr"]);
        // A soft hyphen typed as text stays one, a place to end a line.
        let (itemized, _, _) = setup.run(&[Inline::text("A\u{AD}A", style)]);
        assert_eq!(runs(&itemized), [("A\u{AD}A", "A\u{AD}A", 10.0)]);
        // Code 00AD of a symbol font is a symbol of its own, which no hyphen stands for:
        // Symc maps its codes at U+0020 to U+00FF and has one at 00AD.
        let symc = renamed(
            with_low_symbol_cmap(with_soft_hyphen(minimal())),
            "Officewright Symc",
        );
        let mut setup = Setup::new(vec![minimal(), symc]);
        let style = setup.style(plain(TEST));
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::symbol("Officewright Symc", 0x00AD, style),
        ]);
        assert!(!itemized.text.contains(NON_BREAKING_HYPHEN), "{itemized:?}");
        assert!(!itemized.source.contains('-'), "{itemized:?}");
    }

    #[test]
    fn a_font_that_is_no_symbol_font_draws_a_symbol_s_code_as_it_is_written() {
        // Word draws symbol F0AD of Noto Sans, which has U+00AD but no U+F0AD, with the
        // font's missing-glyph shape, and breaks no line at it (`E-soft-hyphen-font`, cases
        // 03 and 04; #509). Hyph is no symbol font and has U+00AD: symbol F0AD of it is
        // U+F0AD, in its own run, and no soft hyphen. Its code 0041 is U+0041.
        let hyph = renamed(with_soft_hyphen(minimal()), "Officewright Hyph");
        let mut setup = Setup::new(vec![minimal(), hyph]);
        let style = setup.style(plain(TEST));
        let (itemized, report, families) = setup.run(&[
            Inline::text("AA", style),
            Inline::symbol("Officewright Hyph", 0xF0AD, style),
            Inline::text("AA", style),
        ]);
        assert_eq!(
            runs(&itemized),
            [
                ("AA", "AA", 10.0),
                ("\u{F0AD}", "\u{F0AD}", 10.0),
                ("AA", "AA", 10.0)
            ]
        );
        assert_eq!(families, [TEST, "Officewright Hyph", TEST]);
        assert_eq!(
            messages(&report),
            [(
                ReportKind::GlyphMissing,
                "symbol F0AD of \"Officewright Hyph\" cannot be drawn: the font has no such \
                 symbol"
            )]
        );
        // No line may end after it, nor before it.
        let breaks = crate::breaks::BreakMap::new(&itemized.text, true);
        assert_eq!(
            breaks.all(),
            [(itemized.text.len(), crate::breaks::Opportunity::Mandatory)]
        );
        let (itemized, report, _) =
            setup.run(&[Inline::symbol("Officewright Hyph", 0x0041, style)]);
        assert_eq!(runs(&itemized), [("A", "A", 10.0)]);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn text_in_a_symbol_font_is_drawn_as_its_codes_and_its_spaces_end_no_line() {
        use crate::breaks::{BreakMap, Opportunity};
        use crate::testing::{with_low_symbol_cmap, with_symbol_cmap};
        // #720: Symb is a symbol font with its glyphs at U+F020 to U+F0FF. Text in it is
        // drawn as those codes, its space as U+F020, so a line ends after the run only, as
        // Word keeps a run of a symbol font whole (`E-symbol-font.docx`, cases 01 and 07).
        let sym = renamed(with_symbol_cmap(minimal()), "Officewright Symb");
        let mut setup = Setup::new(vec![minimal(), sym]);
        let style = setup.style(plain("Officewright Symb"));
        let (itemized, report, families) = setup.run(&[Inline::text("A A", style)]);
        // The PDF's text is those codes too (#774).
        assert_eq!(
            runs(&itemized),
            [("\u{F041}\u{F020}\u{F041}", "\u{F041}\u{F020}\u{F041}", 10.0)]
        );
        assert_eq!(families, ["Officewright Symb"]);
        assert!(report.is_empty(), "{report:?}");
        let breaks = BreakMap::new(&itemized.text, true);
        assert_eq!(
            breaks.all(),
            [(itemized.text.len(), Opportunity::Mandatory)]
        );
        // Symc maps its codes at U+0020 to U+00FF and has no glyphs at U+F0xx: its text is
        // drawn as written, and a line may end after its space.
        let low = renamed(with_low_symbol_cmap(minimal()), "Officewright Symc");
        let mut setup = Setup::new(vec![minimal(), low]);
        let style = setup.style(plain("Officewright Symc"));
        let (itemized, _, _) = setup.run(&[Inline::text("A A", style)]);
        assert_eq!(runs(&itemized), [("A A", "A A", 10.0)]);
        let breaks = BreakMap::new(&itemized.text, true);
        assert_eq!(breaks.all().first(), Some(&(2, Opportunity::Allowed)));
    }

    #[test]
    fn text_in_a_symbol_font_is_not_capitalized() {
        use crate::testing::{with_low_symbol_cmap, with_symbol_small_a};
        // #772: Word draws "abc" in an installed symbol font in w:caps as typed, and in
        // w:smallCaps as smaller lower case (`E-symbol-font.docx`, cases 13 and 14). Syma
        // has its glyph of `A` at the code of `a`, U+F061, and none at U+F041.
        let sym = renamed(with_symbol_small_a(minimal()), "Officewright Syma");
        let mut setup = Setup::new(vec![minimal(), sym]);
        let caps = setup.style(plain("Officewright Syma").with_caps(true));
        let small = setup.style(plain("Officewright Syma").with_small_caps(true));
        let (itemized, report, families) = setup.run(&[Inline::text("a", caps)]);
        assert_eq!(runs(&itemized), [("\u{F061}", "\u{F061}", 10.0)]);
        assert_eq!(families, ["Officewright Syma"]);
        assert!(report.is_empty(), "{report:?}");
        let (itemized, _, families) = setup.run(&[Inline::text("a", small)]);
        assert_eq!(runs(&itemized), [("\u{F061}", "\u{F061}", 8.0)]);
        assert_eq!(families, ["Officewright Syma"]);
        // A character outside U+0020 to U+00FF is no code of the symbol font, and is
        // capitalized: a hypothesis, as no reference has one in capitals.
        let (itemized, _, _) = setup.run(&[Inline::text("\u{3B1}", caps)]);
        assert_eq!(itemized.text, "\u{391}");
        // Symbol is not installed: its letters stand for the Greek letters of the letters
        // typed, not capitalized either, even where the font drawn in its place is a symbol
        // font.
        let sym = renamed(with_symbol_small_a(minimal()), "Officewright Syma");
        let mut setup = Setup::new(vec![sym]);
        let caps = setup.style(plain("Symbol").with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("ab", caps)]);
        assert_eq!(itemized.text, "\u{3B1}\u{3B2}");
        // Nor is a symbol font found by its PostScript name installed, as Word does not
        // find fonts by it: its text is capitalized as typed.
        let postscript = setup.style(plain("OfficewrightTest-Regular").with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("a", postscript)]);
        assert_eq!(itemized.text, "A");
        // A symbol font that maps its codes at U+0020 to U+00FF: its letters are not
        // capitalized either.
        let low = renamed(with_low_symbol_cmap(minimal()), "Officewright Symc");
        let mut setup = Setup::new(vec![minimal(), low]);
        let caps = setup.style(plain("Officewright Symc").with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("\u{E1}", caps)]);
        assert_eq!(itemized.text, "\u{E1}");
        // A font that is no symbol font still draws them as capitals.
        let mut setup = Setup::new(vec![minimal()]);
        let caps = setup.style(plain(TEST).with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("\u{E1}", caps)]);
        assert_eq!(itemized.text, "\u{C1}");
    }

    #[test]
    fn a_symbol_of_a_text_font_not_installed_is_drawn_with_a_font_that_has_it() {
        // Garamond's stand-in is a copy of the test font named Liberation Serif, which has no
        // hyphen-minus: Hyph draws symbol 002D of Garamond, as it draws such text.
        let serif = crate::testing::with_family(minimal(), "Liberation Serif");
        let hyph = renamed(crate::testing::with_hyphen(minimal()), "Officewright Hyph");
        let mut setup = Setup::new(vec![minimal(), serif, hyph]);
        let style = setup.style(plain(TEST));
        for (code, family) in [(0x0041, "Liberation Serif"), (0x002D, "Officewright Hyph")] {
            let (itemized, _, families) = setup.run(&[Inline::symbol("Garamond", code, style)]);
            let text = char::from_u32(u32::from(code))
                .expect("a character")
                .to_string();
            assert_eq!(runs(&itemized), [(&*text, &*text, 10.0)]);
            assert_eq!(families, [family]);
        }
    }

    #[test]
    fn a_font_that_is_not_installed_is_a_symbol_font_where_it_is_known_to_be_one() {
        use crate::ir::{FontDescription, FontDesign};
        // Text in capitals in a symbol font Word has and the book does not is not
        // capitalized, and reads as its codes: Word's PDF reads symbol 00A3 of Wingdings 2
        // as U+F0A3 (`letter-dol-cobra-election-notice`), and "abc" in capitals in a symbol
        // font as U+F061 to U+F063 (`E-symbol-font`, case 13). The font's own name tells, or
        // the other name the document's font table gives it (`w:altName`), whose font may be
        // installed or not. The character set the table gives (`w:charset` 02) does not: it
        // is there for text fonts too, with their free substitute installed (Times New
        // Roman) or not (Arial), or without one (Verdana, SimSun, MS Gothic).
        let serif = crate::testing::with_family(minimal(), "Liberation Serif");
        let sans = crate::testing::with_family(minimal(), "DejaVu Sans");
        let codes = crate::testing::with_family(
            crate::testing::with_symbol_small_a(minimal()),
            "Installed Pictures",
        );
        let mut setup = Setup::new(vec![minimal(), serif, sans, codes]);
        for (name, other_name, design) in [
            ("Company Pictures", None, FontDesign::Symbol),
            ("Arial", None, FontDesign::Symbol),
            ("Times New Roman", None, FontDesign::Symbol),
            ("Verdana", None, FontDesign::Symbol),
            ("SimSun", None, FontDesign::Symbol),
            // The table LibreOffice writes has two entries for such a font.
            ("MS Gothic", None, FontDesign::Symbol),
            ("MS Gothic", None, FontDesign::Unknown),
            ("Company Text", None, FontDesign::Serif),
            ("Company Sans", Some("Arial"), FontDesign::Symbol),
            ("Company Verdana", Some("Verdana"), FontDesign::Symbol),
            ("Company Test", Some(TEST), FontDesign::Symbol),
            ("Company Signs", Some("Wingdings 2"), FontDesign::Unknown),
            (
                "Company Codes",
                Some("Installed Pictures"),
                FontDesign::Unknown,
            ),
            ("Wingdings 3", Some("Times New Roman"), FontDesign::Unknown),
        ] {
            let font = FontDescription::new(name)
                .with_alternative_name(other_name.map(Into::into))
                .with_design(design);
            setup.document.add_font(font);
        }
        for (family, symbol) in [
            ("Wingdings 2", true),
            ("wingdings 3", true),
            ("Webdings", true),
            ("MT Extra", true),
            ("Marlett", true),
            ("ITC Zapf Dingbats", true),
            ("ZapfDingbats", true),
            ("Zapf Dingbats", true),
            ("company pictures", false),
            ("Arial", false),
            ("Times New Roman", false),
            ("Verdana", false),
            ("SimSun", false),
            ("MS Gothic", false),
            ("Company Sans", false),
            ("Company Verdana", false),
            ("Company Test", false),
            ("Company Signs", true),
            ("Company Codes", true),
            ("Company Text", false),
            ("Elsewhere", false),
        ] {
            let caps = setup.style(plain(family).with_caps(true));
            let style = setup.style(plain(TEST));
            let mut fonts = Fonts::for_document(&setup.book, &setup.document);
            let inlines = [
                Inline::text("abc", caps),
                Inline::symbol(family, 0x0041, style),
                Inline::symbol(family, 0x00A7, style),
            ];
            let itemized = itemize(&setup.document, &inlines, &mut fonts, &Location::default());
            let expected = if symbol {
                (
                    "abc\u{F041}\u{F0A7}",
                    "\u{F061}\u{F062}\u{F063}\u{F041}\u{F0A7}",
                )
            } else {
                ("ABCA\u{A7}", "ABCA\u{A7}")
            };
            assert_eq!((&*itemized.text, &*itemized.source), expected, "{family}");
        }
    }

    #[test]
    fn capitals_look_at_the_font_of_each_character() {
        // `w:ascii` Symbol and `w:hAnsi` another font: é is of the latter, so no code, and
        // is capitalized between the codes of Symbol. The other way round, only é is a code.
        let mut setup = Setup::new(vec![minimal()]);
        for (ascii, high_ansi, text) in [
            ("Symbol", TEST, "\u{F061}\u{C9}\u{F062}"),
            (TEST, "Symbol", "A\u{F0E9}B"),
        ] {
            let fonts = RunFonts::new(ascii).with_high_ansi(high_ansi);
            let style = setup.style(RunStyle::default().with_fonts(fonts).with_caps(true));
            let (itemized, _, _) = setup.run(&[Inline::text("a\u{E9}b", style)]);
            assert_eq!(itemized.source, text, "{ascii}");
        }
        // A soft hyphen in capitals goes with the letter before it, so no font is chosen
        // for it, nor is one reported that is not installed.
        let fonts = RunFonts::new(TEST).with_high_ansi("Garamond");
        let style = setup.style(RunStyle::default().with_fonts(fonts).with_caps(true));
        let (itemized, report, _) = setup.run(&[Inline::text("a\u{AD}a", style)]);
        assert_eq!(itemized.text, "A\u{AD}A");
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn text_in_a_symbol_font_reads_as_word_s_pdf_reads_it() {
        use crate::testing::{with_symbol_cmap, with_symbol_small_a};
        // #774: Word's PDF reads text in an installed symbol font as the codes it draws,
        // U+F000 above the characters typed, also in capitals, which Word does not draw in
        // a symbol font (`E-symbol-font`, cases 01 and 13). Syma has glyphs at U+F020 and
        // U+F061, among others: `B` it has no code for is drawn as written, and reads so.
        let sym = renamed(with_symbol_small_a(minimal()), "Officewright Syma");
        let mut setup = Setup::new(vec![minimal(), sym]);
        let caps = setup.style(plain("Officewright Syma").with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("a B", caps)]);
        assert_eq!(itemized.text, "\u{F061}\u{F020}B");
        assert_eq!(itemized.source, "\u{F061}\u{F020}B");

        // Symbol and Wingdings, which Word has and the book does not: their codes written
        // at U+F0xx read as the characters of Word's tables, U+2022 and U+2212 for Symbol's
        // F0B7 and F02D (`report-hhs-usability-test-plan`,
        // `contract-hhs-sow-usability-testing`), U+25AA and U+2713 for Wingdings' F0A7 and
        // F0FC (`contract-hhs-sow-usability-testing`); a code written at U+0020 to U+00FF
        // reads as the code U+F000 above it, U+F0A8 for Wingdings' U+00A8
        // (`letter-cfpb-validation-notice`), and a symbol of a font that is not installed
        // as the code U+F000 above its low byte, U+F0A3 for symbol 00A3 of Wingdings 2
        // (`letter-dol-cobra-election-notice`). What is drawn stays the same.
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let symbol = setup.style(plain("Symbol"));
        let wingdings = setup.style(plain("Wingdings"));
        let (itemized, _, _) = setup.run(&[
            Inline::text("\u{F0B7}\u{F02D}a", symbol),
            Inline::text("\u{F0A7}\u{F0FC}\u{A8}", wingdings),
            Inline::symbol("Wingdings 2", 0x00A3, style),
            Inline::symbol("Symbol", 0x00B7, style),
            Inline::symbol("Symbol", 0xF0B7, style),
        ]);
        assert_eq!(
            itemized.text,
            "\u{2022}\u{2212}\u{3B1}\u{25AA}\u{2713}\u{25FB}\u{F0A3}\u{2022}\u{2022}"
        );
        assert_eq!(
            itemized.source,
            "\u{2022}\u{2212}\u{F061}\u{25AA}\u{2713}\u{F0A8}\u{F0A3}\u{F0B7}\u{2022}"
        );
        // A soft hyphen of a run of its own in Wingdings, which has no code for it, stays
        // one, and reads so.
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::text("\u{AD}", wingdings),
            Inline::text("A", style),
        ]);
        assert_eq!(itemized.source, "A\u{AD}A");
        // `ß` in capitals is one code of Symbol, not capitalized, and reads as it.
        let caps = setup.style(plain("Symbol").with_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("\u{DF}", caps)]);
        assert_eq!(itemized.text.chars().count(), 1, "{:?}", itemized.text);
        assert_eq!(itemized.source, "\u{F0DF}");
        // `ﬁ`, no code of it, is capitalized to two characters: the first reads as the code
        // it is of Symbol, and the second, which has the font of the first, as it is drawn.
        let (itemized, _, _) = setup.run(&[Inline::text("\u{FB01}", caps)]);
        assert_eq!(itemized.text.chars().count(), 2, "{:?}", itemized.text);
        let sources: Vec<&str> = itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(run) => itemized.source.get(run.source.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(sources, ["\u{F046}I"]);

        // Symbol installed, as Word has it: a code written at U+F0xx reads as the table's
        // character, in text and as a symbol, and a letter as the code it is drawn with.
        let installed = crate::testing::with_family(with_symbol_cmap(minimal()), "Symbol");
        let mut setup = Setup::new(vec![minimal(), installed]);
        let style = setup.style(plain(TEST));
        let symbol = setup.style(plain("Symbol"));
        let (itemized, _, families) = setup.run(&[
            Inline::text("\u{F041}A", symbol),
            Inline::symbol("Symbol", 0xF041, style),
            Inline::symbol("Symbol", 0x0041, style),
        ]);
        assert_eq!(families, ["Symbol", "Symbol"]);
        assert_eq!(itemized.text, "\u{F041}\u{F041}\u{F041}\u{F041}");
        assert_eq!(itemized.source, "\u{391}\u{F041}\u{391}\u{F041}");

        // A font named Symbol that is installed and no symbol font reads as written.
        let named = crate::testing::with_family(minimal(), "Symbol");
        let mut setup = Setup::new(vec![minimal(), named]);
        let style = setup.style(plain(TEST));
        let symbol = setup.style(plain("Symbol"));
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", symbol),
            Inline::symbol("Symbol", 0x0041, style),
        ]);
        assert_eq!(itemized.source, "AA");
    }

    #[test]
    fn a_soft_hyphen_in_a_symbol_font_stays_one_and_only_symbol_fonts_draw_text_as_codes() {
        use crate::breaks::{BreakMap, Opportunity};
        use crate::testing::{with_codes_raised, with_symbol_soft_hyphen};
        // Review of #757: a soft hyphen in a run of its own style in a symbol font that has
        // a glyph at U+F0AD stays a soft hyphen, a place to end a line, not that code.
        let sym = renamed(with_symbol_soft_hyphen(minimal()), "Officewright Symb");
        let mut setup = Setup::new(vec![minimal(), sym]);
        let style = setup.style(plain("Officewright Symb"));
        let other = setup.style(plain("Officewright Symb").with_bold(true));
        let (itemized, _, _) = setup.run(&[
            Inline::text("A", style),
            Inline::text("\u{AD}", other),
            Inline::text("A", style),
        ]);
        assert!(itemized.text.contains('\u{AD}'), "{:?}", itemized.text);
        let after = itemized
            .text
            .find('\u{AD}')
            .map(|at| at + '\u{AD}'.len_utf8());
        let breaks = BreakMap::new(&itemized.text, true);
        assert_eq!(
            after.and_then(|at| breaks.at(at)),
            Some(Opportunity::Allowed),
            "{:?}",
            itemized.text
        );
        // Rais is no symbol font and has its glyph of `A` at U+F041 only: text in it is not
        // drawn as that code, but as written, from a font that has it.
        let raised = renamed(with_codes_raised(minimal()), "Officewright Rais");
        let mut setup = Setup::new(vec![minimal(), raised]);
        let style = setup.style(plain("Officewright Rais"));
        let (itemized, _, _) = setup.run(&[Inline::text("A", style)]);
        assert_eq!(itemized.text, "A");
    }

    #[test]
    fn a_symbol_font_draws_a_symbol_s_code_and_its_low_byte_alike() {
        use crate::testing::{with_low_symbol_cmap, with_symbol_cmap};
        // Symb is a symbol font: its codes F041 and 0041 are both its glyph at U+F041.
        let sym = renamed(with_symbol_cmap(minimal()), "Officewright Symb");
        let mut setup = Setup::new(vec![minimal(), sym]);
        let style = setup.style(plain(TEST));
        let (itemized, report, families) = setup.run(&[
            Inline::symbol("Officewright Symb", 0xF041, style),
            Inline::symbol("Officewright Symb", 0x0041, style),
        ]);
        // Both read as U+F041 in the PDF's text, as in Word's (#774).
        assert_eq!(
            runs(&itemized),
            [("\u{F041}\u{F041}", "\u{F041}\u{F041}", 10.0)]
        );
        assert_eq!(families, ["Officewright Symb"]);
        assert!(report.is_empty(), "{report:?}");
        // Symc is a symbol font that maps its codes at U+0020 to U+00FF: both codes are
        // its glyph at U+0041, and read as that code.
        let low = renamed(with_low_symbol_cmap(minimal()), "Officewright Symc");
        let mut setup = Setup::new(vec![minimal(), low]);
        let style = setup.style(plain(TEST));
        let (itemized, report, families) = setup.run(&[
            Inline::symbol("Officewright Symc", 0xF041, style),
            Inline::symbol("Officewright Symc", 0x0041, style),
        ]);
        assert_eq!(runs(&itemized), [("AA", "AA", 10.0)]);
        assert_eq!(families, ["Officewright Symc"]);
        assert!(report.is_empty(), "{report:?}");
        // A code neither has, 0042, is drawn U+F000 above, with the font's missing-glyph
        // shape, and reported; it reads as what is drawn.
        let (itemized, report, _) =
            setup.run(&[Inline::symbol("Officewright Symc", 0x0042, style)]);
        assert_eq!(runs(&itemized), [("\u{F042}", "\u{F042}", 10.0)]);
        assert_eq!(messages(&report).len(), 1, "{report:?}");
    }

    #[test]
    fn a_symbol_a_font_cannot_draw_is_its_code_as_written() {
        use crate::testing::with_codes_raised;
        // Rais is no symbol font and has its glyph of `A` at U+F041 only: its symbol 0041
        // is U+0041, which it has no glyph for, so its missing-glyph shape, reported.
        let raised = renamed(with_codes_raised(minimal()), "Officewright Rais");
        let mut setup = Setup::new(vec![minimal(), raised]);
        let style = setup.style(plain(TEST));
        let (itemized, report, _) =
            setup.run(&[Inline::symbol("Officewright Rais", 0x0041, style)]);
        assert_eq!(runs(&itemized), [("A", "A", 10.0)]);
        assert_eq!(
            messages(&report),
            [(
                ReportKind::GlyphMissing,
                "symbol 0041 of \"Officewright Rais\" cannot be drawn: the font has no such \
                 symbol"
            )]
        );
        // Its symbol F041 is its glyph.
        let (itemized, report, _) =
            setup.run(&[Inline::symbol("Officewright Rais", 0xF041, style)]);
        assert_eq!(runs(&itemized), [("\u{F041}", "\u{F041}", 10.0)]);
        assert!(report.is_empty(), "{report:?}");
        // Its symbol 000D, a carriage return it has no glyph for, is drawn as U+F00D, so that
        // no line ends at it.
        let (itemized, report, _) = setup.run(&[
            Inline::text("A", style),
            Inline::symbol("Officewright Rais", 0x000D, style),
            Inline::text("A", style),
        ]);
        assert_eq!(
            runs(&itemized),
            [("A", "A", 10.0), ("\u{F00D}", "\r", 10.0), ("A", "A", 10.0)]
        );
        let breaks = crate::breaks::BreakMap::new(&itemized.text, true);
        assert_eq!(
            breaks.all(),
            [(itemized.text.len(), crate::breaks::Opportunity::Mandatory)]
        );
        assert_eq!(messages(&report).len(), 1, "{report:?}");
        // Its symbols 0081 and 0085, control characters, and 00A0, a space, which it has no
        // glyphs for either, are drawn U+F000 above, in a run of their own, so that they
        // take no part in the line; each is reported.
        for code in [0x0081, 0x0085, 0x00A0] {
            let (itemized, report, _) = setup.run(&[
                Inline::text("A", style),
                Inline::symbol("Officewright Rais", code, style),
                Inline::text("A", style),
            ]);
            let drawn = char::from_u32(0xF000 | u32::from(code)).map(String::from);
            let source = char::from_u32(u32::from(code)).map(String::from);
            let middle = runs(&itemized)
                .get(1)
                .map(|run| (run.0.to_owned(), run.1.to_owned()));
            assert_eq!(middle, drawn.zip(source), "{code:04X}");
            let breaks = crate::breaks::BreakMap::new(&itemized.text, true);
            assert_eq!(
                breaks.all(),
                [(itemized.text.len(), crate::breaks::Opportunity::Mandatory)],
                "{code:04X}"
            );
            assert_eq!(messages(&report).len(), 1, "{code:04X}: {report:?}");
        }
        // Its symbol 0020, a space, is drawn U+F000 above too, where it has a glyph: drawn,
        // so not reported.
        let (itemized, report, _) =
            setup.run(&[Inline::symbol("Officewright Rais", 0x0020, style)]);
        assert_eq!(runs(&itemized), [("\u{F020}", " ", 10.0)]);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn a_list_label_comes_first_in_runs_of_its_own_then_its_suffix() {
        use crate::ir::{LevelAlignment, Suffix};

        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let hidden = setup.style(plain(TEST).with_hidden(true));
        let big = setup.style(plain(TEST).with_size(Pt(20.0)));
        let itemized = |label: &Label| {
            let mut fonts = Fonts::new(&setup.book);
            let inlines = [Inline::text("A", style)];
            itemize_with(
                &setup.document,
                (Some(label), &inlines),
                (&mut fonts, &mut Shaper::new()),
                &Location::default(),
                None,
            )
        };
        let label = |suffix, style| Label {
            text: "AA".into(),
            style,
            suffix,
            alignment: LevelAlignment::End,
        };
        let tabbed = itemized(&label(Suffix::Tab, style));
        assert_eq!(runs(&tabbed), [("AA", "AA", 10.0), ("A", "A", 10.0)]);
        assert!(matches!(tabbed.items.get(1), Some(Item::Tab(_))));
        assert_eq!(
            tabbed.label,
            Some(LabelItems {
                text: 1,
                with_suffix: 2,
                alignment: LevelAlignment::End
            })
        );
        // A space after it is a run of its own too, so that the label's width is its own.
        let spaced = itemized(&label(Suffix::Space, style));
        assert_eq!(
            runs(&spaced),
            [("AA", "AA", 10.0), (" ", " ", 10.0), ("A", "A", 10.0)]
        );
        assert_eq!(
            spaced.label.map(|label| (label.text, label.with_suffix)),
            Some((1, 2))
        );
        let bare = itemized(&label(Suffix::Nothing, style));
        assert_eq!(
            bare.label.map(|label| (label.text, label.with_suffix)),
            Some((1, 1))
        );
        // The label and its suffix are in the label's own style.
        let own = itemized(&label(Suffix::Space, big));
        assert_eq!(
            runs(&own),
            [("AA", "AA", 20.0), (" ", " ", 20.0), ("A", "A", 10.0)]
        );
        // A hidden label is not drawn, nor its suffix.
        let none = itemized(&label(Suffix::Tab, hidden));
        assert_eq!(runs(&none), [("A", "A", 10.0)]);
        assert_eq!(none.label, None);
    }

    #[test]
    fn a_list_label_comes_after_the_page_breaks_its_paragraph_begins_with() {
        use crate::ir::{
            AnchoredObject, BreakClear, DocumentSettings, HorizontalAnchor, ImageData, ImageFormat,
            LevelAlignment, ObjectContent, Picture, Size, Suffix, VerticalAnchor,
        };

        let mut setup = Setup::new(vec![minimal()]);
        let settings = DocumentSettings::default().with_compat_mode(CompatMode::Word2013);
        setup.document = Document::new(settings);
        let style = setup.style(plain(TEST));
        let hidden = setup.style(plain(TEST).with_hidden(true));
        let image = setup
            .document
            .add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let label = Label {
            text: "AA".into(),
            style,
            suffix: Suffix::Tab,
            alignment: LevelAlignment::Start,
        };
        // Each item as a letter, with the items before the text and the label's end.
        let itemized = |inlines: &[Inline]| {
            let mut fonts = Fonts::new(&setup.book);
            let itemized = itemize_with(
                &setup.document,
                (Some(&label), inlines),
                (&mut fonts, &mut Shaper::new()),
                &Location::default(),
                None,
            );
            let items: String = itemized
                .items
                .iter()
                .map(|item| match item {
                    Item::Text(run) => &itemized.text[run.range.clone()],
                    Item::Tab(_) => ">",
                    Item::Break(BreakKind::Line(_), _) => "l",
                    Item::Break(..) => "p",
                    // Its path leads to it, past the breaks before it.
                    Item::Anchored(path) => match crate::lines::inline_at(inlines, path) {
                        Some(Inline::Anchored(_)) => "f",
                        _ => "!",
                    },
                    _ => "?",
                })
                .collect();
            let label = itemized.label.map(|label| (label.text, label.with_suffix));
            (items, itemized.leading, label)
        };
        let page = || Inline::page_break(style);
        let column = || Inline::column_break(style);
        let text = |text: &str| Inline::text(text, style);
        let anchored = || {
            Inline::anchored(AnchoredObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(10.0), Pt(10.0)),
                HorizontalAnchor::default(),
                VerticalAnchor::default(),
            ))
        };
        let after = |items: &str, leading| {
            let end = (leading + 1, leading + 2);
            (items.to_owned(), leading, Some(end))
        };
        // After the break, or the last of several, with marks, hidden text and floating
        // objects among them; its items keep their places among the paragraph's inlines.
        assert_eq!(itemized(&[page(), text("A")]), after("pAA>A", 1));
        assert_eq!(itemized(&[column(), text("A")]), after("pAA>A", 1));
        assert_eq!(
            itemized(&[
                Inline::bookmark("B"),
                page(),
                Inline::text("A", hidden),
                anchored(),
                text(""),
                page(),
                text("A"),
            ]),
            after("pfpAA>A", 3)
        );
        // What follows the last break comes after the label, a floating object too.
        assert_eq!(
            itemized(&[page(), anchored(), text("A")]),
            after("pAA>fA", 1)
        );
        // A line break, a tab or text before a page break starts the paragraph's text.
        let line = || Inline::line_break(BreakClear::None, style);
        assert_eq!(itemized(&[line(), page(), text("A")]), after("AA>lpA", 0));
        assert_eq!(
            itemized(&[Inline::tab(style), page(), text("A")]),
            after("AA>>pA", 0)
        );
        assert_eq!(itemized(&[text("A"), page()]), after("AA>Ap", 0));
        assert_eq!(itemized(&[]), after("AA>", 0));
        // Where nothing that shows follows the break, there is no label in this mode.
        assert_eq!(itemized(&[page()]), ("p".to_owned(), 0, None));
        assert_eq!(
            itemized(&[page(), anchored(), Inline::text("A", hidden)]),
            ("pf".to_owned(), 0, None)
        );
    }

    #[test]
    fn a_link_around_the_page_break_a_list_item_begins_with_leaves_its_label_out() {
        use crate::ir::LevelAlignment;

        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let label = Label {
            text: "AA".into(),
            style,
            suffix: Suffix::Tab,
            alignment: LevelAlignment::Start,
        };
        let target = Arc::new(LinkTarget::Bookmark("B".into()));
        let links = |inlines: &[Inline]| {
            let mut fonts = Fonts::new(&setup.book);
            let itemized = itemize_with(
                &setup.document,
                (Some(&label), inlines),
                (&mut fonts, &mut Shaper::new()),
                &Location::default(),
                None,
            );
            // The item each starts at, and its text.
            let spans = itemized.links.iter().map(|link| {
                assert!(Arc::ptr_eq(&link.target, &target));
                let text = &itemized.text[link.start.text..link.end.text];
                (link.start.item, text.to_owned())
            });
            spans.collect::<Vec<_>>()
        };
        let span = |item: usize, text: &str| (item, text.to_owned());
        let start = || Inline::link_start(Arc::clone(&target));
        let (page, text) = (|| Inline::page_break(style), || Inline::text("A", style));
        // The items are the break, the label, its tab and the text: the link holds the break
        // and the text.
        assert_eq!(
            links(&[start(), page(), text(), Inline::link_end()]),
            [span(0, ""), span(3, "A")]
        );
        // One that ends with the break, and one that starts after it.
        assert_eq!(
            links(&[start(), page(), Inline::link_end(), text()]),
            [span(0, "")]
        );
        assert_eq!(
            links(&[page(), start(), text(), Inline::link_end()]),
            [span(3, "A")]
        );
    }

    #[test]
    fn reads_symbol_codes_that_are_unicode_characters_as_such() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let (itemized, _, _) = setup.run(&[
            Inline::symbol(TEST, 0x00C1, style),
            Inline::symbol(TEST, 0x2022, style),
            Inline::symbol("Wingdings", 0xF071, style),
        ]);
        // Á of the font itself, U+2022 as a character, Wingdings' shadowed box as Unicode.
        assert_eq!(itemized.text, "\u{C1}\u{2022}\u{2751}");
    }

    #[test]
    fn capitals_win_over_small_capitals() {
        let mut setup = Setup::new(vec![minimal()]);
        let both = setup.style(plain(TEST).with_caps(true).with_small_caps(true));
        let (itemized, _, _) = setup.run(&[Inline::text("a", both)]);
        assert_eq!(runs(&itemized), [("A", "A", 10.0)]);
    }

    #[test]
    fn east_asian_text_takes_the_east_asian_language() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(
            plain(TEST).with_language(
                Language::default()
                    .with_latin(Some("en-US".into()))
                    .with_east_asia(Some("ja-JP".into())),
            ),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("A\u{6F22}", style)]);
        let languages: Vec<Option<&str>> = itemized
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(run) => Some(run.language.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(languages, [Some("en-US"), Some("ja-JP")]);
    }

    #[test]
    fn capitalizes_i_the_turkic_way_by_the_primary_language() {
        let mut setup = Setup::new(vec![minimal()]);
        for (tag, expected) in [
            ("az-Latn-AZ", "\u{130}"),
            ("TR", "\u{130}"),
            ("trv", "I"),
            ("en", "I"),
        ] {
            let style = setup.style(
                plain(TEST)
                    .with_caps(true)
                    .with_language(Language::default().with_latin(Some(tag.into()))),
            );
            let (itemized, _, _) = setup.run(&[Inline::text("i", style)]);
            assert_eq!(itemized.text, expected, "{tag}");
        }
    }

    #[test]
    fn kerning_compares_the_formatted_size_with_the_threshold() {
        let mut setup = Setup::new(vec![minimal()]);
        // Small capitals of a 12 pt run kerned from 12 pt: drawn at 9.5 pt, kerned all
        // the same, as the capitals next to them.
        let id = setup.style(
            plain(TEST)
                .with_size(Pt(12.0))
                .with_kern_min(Some(Pt(12.0)))
                .with_small_caps(true)
                .with_ligatures(crate::ir::Ligatures::default().with_standard(true))
                .with_contextual_alternates(true)
                .with_language(Language::default().with_latin(Some("ro".into()))),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("a", id)]);
        let run = first_run(&itemized);
        assert_eq!(run.size, Pt(9.5));
        let asked = request(run, setup.document.run_style(id).unwrap());
        assert!(asked.features.kerning);
        assert!(asked.features.ligatures.standard());
        assert!(asked.features.contextual_alternates);
        assert_eq!(asked.script, Some(*b"Latn"));
        assert_eq!(asked.language.as_deref(), Some("ro"));
        // Below the threshold, no kerning; common characters only, no script.
        let small = setup.style(
            plain(TEST)
                .with_size(Pt(11.99))
                .with_kern_min(Some(Pt(12.0))),
        );
        let (itemized, _, _) = setup.run(&[Inline::text("12", small)]);
        let asked = request(
            first_run(&itemized),
            setup.document.run_style(small).unwrap(),
        );
        assert!(!asked.features.kerning);
        assert_eq!(asked.script, None);
    }

    #[test]
    fn reports_runs_shaped_without_the_faces_layout_tables() {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let location = Location::default();
        let tables = Some(Nominal::Tables);
        report_shaping(&mut fonts, &ShapedRun::for_tests(None, 0), "F", &location);
        report_shaping(&mut fonts, &ShapedRun::for_tests(tables, 0), "F", &location);
        report_shaping(&mut fonts, &ShapedRun::for_tests(tables, 2), "F", &location);
        // Issue #405: a face, or the whole document, whose shaping took more work than
        // the layout allows for the length of its text.
        let face = Some(Nominal::FaceWork);
        report_shaping(&mut fonts, &ShapedRun::for_tests(face, 0), "G", &location);
        let document = Some(Nominal::DocumentWork);
        report_shaping(
            &mut fonts,
            &ShapedRun::for_tests(document, 0),
            "H",
            &location,
        );
        let report = fonts.into_report();
        assert_eq!(
            messages(&report),
            [
                (
                    ReportKind::FeatureUnsupported,
                    "the layout tables of \"F\" cannot be used; its text is drawn without \
                     kerning, ligatures or mark positioning"
                ),
                (
                    ReportKind::GlyphMissing,
                    "the layout tables of \"F\" name glyphs it does not have; the \
                     missing-glyph shape is drawn instead"
                ),
                (
                    ReportKind::FeatureUnsupported,
                    "shaping text in \"G\" takes more work than the layout allows for the \
                     length of the text; its text is drawn without kerning, ligatures or mark \
                     positioning"
                ),
                (
                    ReportKind::FeatureUnsupported,
                    "shaping the document's text has taken more work than the layout allows \
                     for its length; the text in \"H\" after that point is drawn without \
                     kerning, ligatures or mark positioning"
                ),
            ]
        );
    }

    #[test]
    fn an_installed_symbol_font_stays_in_a_style_it_lacks() {
        // Symbol is installed, but not in bold: it draws bold synthetically, and its codes
        // are its own, not the Unicode characters they stand for.
        let symbol = crate::testing::with_family(minimal(), "Symbol");
        let mut setup = Setup::new(vec![minimal(), symbol]);
        let bold_symbol = setup.style(plain("Symbol").with_bold(true));
        let bold = setup.style(plain(TEST).with_bold(true));
        let (itemized, _, families) = setup.run(&[
            Inline::text("A", bold_symbol),
            Inline::symbol("Symbol", 0x0041, bold),
        ]);
        assert_eq!(itemized.text, "AA");
        assert_eq!(families, ["Symbol", "Symbol"]);
        assert!(first_run(&itemized).synthetic_bold);
    }

    #[test]
    fn keeps_the_capitals_of_one_character_together() {
        // ŉ in capitals is ʼN. The rule gives ʼ (a spacing modifier letter) the East
        // Asian font with the hint, and N the ASCII one; they stay one cluster all the
        // same, in the font of the first.
        let mut setup = Setup::new(vec![minimal(), renamed(minimal(), "Officewright Zzzz")]);
        let fonts = RunFonts::new(TEST)
            .with_east_asia("Officewright Zzzz")
            .with_hint(crate::ir::FontHint::EastAsia);
        let style = setup.style(RunStyle::default().with_fonts(fonts).with_caps(true));
        let (itemized, _, families) = setup.run(&[Inline::text("\u{149}", style)]);
        assert_eq!(runs(&itemized), [("\u{2BC}N", "\u{2BC}N", 10.0)]);
        assert_eq!(families, ["Officewright Zzzz"]);
    }

    #[test]
    fn cuts_long_runs_where_harfrust_starts_a_cluster() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        // Thai sara i (U+0E34) and Devanagari vowel sign i (U+093F) are marks of combining
        // class 0; the limit falls before one of them, after its base.
        for pair in ["\u{E01}\u{E34}", "\u{915}\u{93F}"] {
            let text = pair.repeat(2000);
            let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
            let pieces = runs(&itemized);
            assert!(pieces.len() > 1);
            for (text, _, _) in &pieces {
                assert!(text.len() <= MAX_RUN_BYTES);
                assert!(
                    text.starts_with(|ch: char| pair.starts_with(ch)),
                    "{pair:?}"
                );
            }
        }
        // A space followed by a mark is no place to cut either: the mark belongs to the
        // space. The run ends at the next cluster instead.
        let text = format!("{} \u{E34}\u{E01}", "\u{E01}".repeat(1364));
        let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
        let pieces = runs(&itemized);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces.get(1).map(|piece| piece.0), Some("\u{E01}"));
        // After a space followed by a base, it is.
        let text = format!("{} \u{E01}\u{E34}\u{E01}", "\u{E01}".repeat(1363));
        let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
        let pieces = runs(&itemized);
        assert_eq!(
            pieces.get(1).map(|piece| piece.0),
            Some("\u{E01}\u{E34}\u{E01}")
        );
    }

    #[test]
    fn orders_fallbacks_for_each_requested_family() {
        // Both families lack Á; each falls back to the face that shares its first word,
        // although the other comes first in the book.
        let mut setup = Setup::new(vec![
            without_a_acute("Alphaaaaaaaa Lite"),
            without_a_acute("Betaaaaaaaaa Lite"),
            renamed(minimal(), "Alphaaaaaaaa Zzzz"),
            renamed(minimal(), "Betaaaaaaaaa Zzzz"),
        ]);
        let alpha = setup.style(plain("Alphaaaaaaaa Lite"));
        let beta = setup.style(plain("Betaaaaaaaaa Lite"));
        let (_, _, families) =
            setup.run(&[Inline::text("\u{C1}", alpha), Inline::text("\u{C1}", beta)]);
        assert_eq!(families, ["Alphaaaaaaaa Zzzz", "Betaaaaaaaaa Zzzz"]);
    }

    #[test]
    fn reports_missing_characters_at_the_paragraph_of_the_first() {
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let book = &setup.book;
        let mut fonts = Fonts::new(book);
        let at = |index: usize| {
            let mut location = Location::default();
            location.push(crate::report::Step::Field("blocks"));
            location.push(crate::report::Step::Index(index));
            location
        };
        for index in [3, 5] {
            itemize(
                &setup.document,
                &[Inline::text("\u{4E2D}\u{6587}", style)],
                &mut fonts,
                &at(index),
            );
        }
        let report = fonts.into_report();
        let entry = report.iter().next().unwrap();
        assert_eq!(entry.kind(), ReportKind::GlyphMissing);
        assert_eq!(entry.location(), &at(3));
        assert_eq!(report.len(), 1, "{report:?}");
    }

    #[test]
    fn keeps_format_characters_off_the_start_of_a_cut_run() {
        // HarfRust starts a cluster at these, but they belong to the character before.
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        for ch in ['\u{AD}', '\u{200B}', '\u{200C}', '\u{2060}'] {
            let text = format!("{}{ch}AAAA", "A".repeat(4095));
            let (itemized, _, _) = setup.run(&[Inline::text(&text, style)]);
            let pieces = runs(&itemized);
            assert_eq!(pieces.len(), 2, "{ch:?}");
            for (text, _, _) in &pieces {
                assert!(text.starts_with('A'), "{ch:?}");
            }
        }
    }

    #[test]
    fn cuts_long_runs_in_a_face_harfrust_cannot_read_where_a_cluster_starts() {
        // Without HarfRust's clusters, marks and joiners still stay with their base, and the
        // capitals of one character together.
        let mut setup = Setup::new(vec![minimal()]);
        let style = setup.style(plain(TEST));
        let caps = setup.style(plain(TEST).with_caps(true));
        let mut fonts = Fonts::new(&setup.book);
        let ids: Vec<_> = setup.book.faces().map(|(id, _)| id).collect();
        for id in ids {
            fonts.load_unreadable(id);
        }
        let text = "e\u{301}".repeat(2000);
        let inlines = [Inline::text(&text, style)];
        let itemized = itemize(&setup.document, &inlines, &mut fonts, &Location::default());
        let pieces = runs(&itemized);
        assert!(pieces.len() > 1);
        for (text, _, _) in &pieces {
            assert!(text.starts_with('e'));
        }
        let text = format!("A{}", "\u{DF}".repeat(3000));
        let inlines = [Inline::text(&text, caps)];
        let itemized = itemize(&setup.document, &inlines, &mut fonts, &Location::default());
        let mut end = 0;
        for item in &itemized.items {
            let Item::Text(run) = item else { continue };
            assert_eq!(run.source.start, end, "{run:?}");
            assert_eq!(run.range.len(), run.source.len());
            end = run.source.end;
        }
        assert_eq!(end, itemized.source.len());
        let shaped = shape_runs(
            &setup.document,
            &itemized,
            &mut fonts,
            &mut Shaper::new(),
            &Location::default(),
        );
        assert!(shaped.iter().flatten().all(|run| run.is_nominal()));
    }
}
