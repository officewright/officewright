//! The text and objects inside a paragraph.

use std::sync::Arc;

use officewright_core::Pt;

use super::image::{AnchoredObject, InlineObject};
use super::macros::{ir_struct, no_rules};
use super::paragraph::PositionTab;
use super::section::NumberFormat;
use super::walk::{Check, Checker, Clamp, Clamper};
use super::{NoteId, RunStyleId, rules};
use crate::Result;

/// A piece of a paragraph's content, in reading order.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Inline {
    /// Text in one run style. It holds no control characters: tabs and breaks are
    /// inlines of their own. A soft hyphen (U+00AD) in the text works as
    /// [`SoftHyphen`](Self::SoftHyphen) does.
    #[non_exhaustive]
    Text {
        /// The text.
        text: String,
        /// Its formatting.
        style: RunStyleId,
    },
    /// A tab character, which moves the text after it to the next tab stop.
    #[non_exhaustive]
    Tab {
        /// The formatting, which the tab's leader is drawn with.
        style: RunStyleId,
    },
    /// An absolute position tab, which moves the text after it to a place in the line that
    /// no tab stop moves, on the next line where this one is already past it.
    #[non_exhaustive]
    PositionTab {
        /// The place.
        tab: PositionTab,
        /// The formatting, which the tab's leader is drawn with.
        style: RunStyleId,
    },
    /// A break: the end of a line, page or column.
    #[non_exhaustive]
    Break {
        /// What it ends.
        kind: BreakKind,
        /// The formatting, which gives the height of a line that holds only the break.
        style: RunStyleId,
    },
    /// A field: a value Word computes, such as the page number.
    Field(Field),
    /// A symbol from a font, by its code in that font (`w:sym`).
    #[non_exhaustive]
    Symbol {
        /// The font, such as `Wingdings`; many symbols may share one name.
        font: Arc<str>,
        /// The character code in the font, as written: symbol fonts use U+F020 to
        /// U+F0FF.
        code: u16,
        /// The formatting.
        style: RunStyleId,
    },
    /// A place where a word may be hyphenated: invisible unless the line breaks there,
    /// when it shows as a hyphen.
    #[non_exhaustive]
    SoftHyphen {
        /// The formatting of the hyphen.
        style: RunStyleId,
    },
    /// A hyphen that the line does not break at.
    #[non_exhaustive]
    NoBreakHyphen {
        /// The formatting.
        style: RunStyleId,
    },
    /// The check box of a legacy form (`FORMCHECKBOX`): a square with a cross in it when it
    /// is on, which counts in its line as a character of its size.
    #[non_exhaustive]
    CheckBox {
        /// Whether it is on.
        checked: bool,
        /// Its size; `None` for the font size of its formatting.
        size: Option<Pt>,
        /// The formatting.
        style: RunStyleId,
    },
    /// A drawing object in the line, such as a picture, which sits on the baseline like a
    /// large character.
    Object(InlineObject),
    /// A floating object anchored here. It takes no room in the line.
    Anchored(Box<AnchoredObject>),
    /// The reference to a footnote or an endnote: its number in the text. Word ignores
    /// one in a comment or a text box (MS-OI29500 2.1.302 b and 2.1.305 a), which shows
    /// no number; one in a header or footer shows no number either, unless the body
    /// numbers its note, and the layout reports it.
    #[non_exhaustive]
    NoteReference {
        /// The note.
        note: NoteId,
        /// Whether the text that follows is the mark, in place of the number
        /// (`w:customMarkFollows`).
        custom_mark: bool,
        /// The formatting of the number.
        style: RunStyleId,
    },
    /// The number of the note this content belongs to, at the start of a note
    /// (`w:footnoteRef`, `w:endnoteRef`). Outside a note it shows nothing.
    #[non_exhaustive]
    NoteNumber {
        /// The formatting.
        style: RunStyleId,
    },
    /// The short line above the notes on a page (`w:separator`).
    #[non_exhaustive]
    Separator {
        /// The formatting.
        style: RunStyleId,
    },
    /// The full-width line above notes continued from the previous page
    /// (`w:continuationSeparator`).
    #[non_exhaustive]
    ContinuationSeparator {
        /// The formatting.
        style: RunStyleId,
    },
    /// The start of a hyperlink (`w:hyperlink`, a `HYPERLINK` field): what the paragraph
    /// draws from here to the next [`LinkEnd`](Self::LinkEnd), the next link's start or
    /// the end of the paragraph goes to `target` when it is clicked. The marks are read in
    /// reading order, those in a field's result where the layout shows that result: not in
    /// the stored result of a field it computes, such as `PAGE`.
    #[non_exhaustive]
    LinkStart {
        /// Where the link goes. Links given one `Arc` share it ([`Inline::link_start`]).
        target: Arc<LinkTarget>,
    },
    /// The end of the link started last; outside a link it does nothing.
    LinkEnd,
    /// The start of a bookmark (`w:bookmarkStart`): the place that links to its name go
    /// to ([`LinkTarget::Bookmark`]), the top of the line that holds what follows it.
    #[non_exhaustive]
    Bookmark {
        /// The bookmark's name.
        name: String,
    },
}

impl Inline {
    /// Text in a run style.
    pub fn text(text: impl Into<String>, style: RunStyleId) -> Self {
        Self::Text {
            text: text.into(),
            style,
        }
    }

    /// A tab character.
    pub fn tab(style: RunStyleId) -> Self {
        Self::Tab { style }
    }

    /// An absolute position tab.
    pub fn position_tab(tab: PositionTab, style: RunStyleId) -> Self {
        Self::PositionTab { tab, style }
    }

    /// A line break: the text after it starts a new line of the same paragraph, below
    /// the floating objects `clear` names.
    pub fn line_break(clear: BreakClear, style: RunStyleId) -> Self {
        Self::Break {
            kind: BreakKind::Line(clear),
            style,
        }
    }

    /// A page break.
    pub fn page_break(style: RunStyleId) -> Self {
        Self::Break {
            kind: BreakKind::Page,
            style,
        }
    }

    /// A column break.
    pub fn column_break(style: RunStyleId) -> Self {
        Self::Break {
            kind: BreakKind::Column,
            style,
        }
    }

    /// A symbol from a font.
    pub fn symbol(font: impl Into<Arc<str>>, code: u16, style: RunStyleId) -> Self {
        Self::Symbol {
            font: font.into(),
            code,
            style,
        }
    }

    /// A soft hyphen.
    pub fn soft_hyphen(style: RunStyleId) -> Self {
        Self::SoftHyphen { style }
    }

    /// A non-breaking hyphen.
    pub fn no_break_hyphen(style: RunStyleId) -> Self {
        Self::NoBreakHyphen { style }
    }

    /// The check box of a legacy form, on or off (`checked`), of `size`, or as large as the
    /// text of its style where that is `None`.
    pub fn check_box(checked: bool, size: Option<Pt>, style: RunStyleId) -> Self {
        Self::CheckBox {
            checked,
            size,
            style,
        }
    }

    /// A floating object anchored here.
    pub fn anchored(object: AnchoredObject) -> Self {
        Self::Anchored(Box::new(object))
    }

    /// The reference to a note.
    pub fn note_reference(note: NoteId, custom_mark: bool, style: RunStyleId) -> Self {
        Self::NoteReference {
            note,
            custom_mark,
            style,
        }
    }

    /// The number of the note this content belongs to.
    pub fn note_number(style: RunStyleId) -> Self {
        Self::NoteNumber { style }
    }

    /// The line above the notes on a page.
    pub fn separator(style: RunStyleId) -> Self {
        Self::Separator { style }
    }

    /// The line above notes continued from the previous page.
    pub fn continuation_separator(style: RunStyleId) -> Self {
        Self::ContinuationSeparator { style }
    }

    /// The start of a link to `target`. Links given one `Arc` share their target: the
    /// layout keeps that one copy of it, however many links and lines go there.
    pub fn link_start(target: impl Into<Arc<LinkTarget>>) -> Self {
        Self::LinkStart {
            target: target.into(),
        }
    }

    /// The end of a link.
    pub fn link_end() -> Self {
        Self::LinkEnd
    }

    /// The start of the bookmark `name`.
    pub fn bookmark(name: impl Into<String>) -> Self {
        Self::Bookmark { name: name.into() }
    }
}

impl From<InlineObject> for Inline {
    fn from(object: InlineObject) -> Self {
        Self::Object(object)
    }
}

impl From<Field> for Inline {
    fn from(field: Field) -> Self {
        Self::Field(field)
    }
}

impl Check for Inline {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        match self {
            Self::Text { text, style } => {
                if let Some((offset, ch)) = text.char_indices().find(|(_, ch)| ch.is_control()) {
                    return Err(checker.error(format!(
                        "text has the control character U+{:04X} at byte {offset}; tabs and \
                         breaks are inlines of their own",
                        u32::from(ch)
                    )));
                }
                checker.visit("style", style)
            }
            Self::Tab { style }
            | Self::PositionTab { style, .. }
            | Self::Break { style, .. }
            | Self::Symbol { style, .. }
            | Self::SoftHyphen { style }
            | Self::NoBreakHyphen { style }
            | Self::NoteNumber { style }
            | Self::Separator { style }
            | Self::ContinuationSeparator { style } => checker.visit("style", style),
            Self::CheckBox { size, style, .. } => {
                checker.enter("size");
                size.check(checker)?;
                rules::non_negative_if_set(size, checker)?;
                checker.leave();
                checker.visit("style", style)
            }
            Self::Object(object) => object.check(checker),
            Self::Anchored(object) => object.check(checker),
            // Any target and name can be written: the painter leaves out what a PDF
            // cannot hold, and reports it.
            Self::LinkStart { .. } | Self::LinkEnd | Self::Bookmark { .. } => Ok(()),
            Self::NoteReference { note, style, .. } => {
                // Notes are laid out where they are referenced, so a reference in a note
                // could make a note contain itself.
                if checker.in_note() {
                    return Err(checker.error("a note reference inside a note or its separators"));
                }
                checker.visit("note", note)?;
                checker.visit("style", style)
            }
            Self::Field(field) => {
                if checker.in_field_result() {
                    return Err(checker.error(
                        "a field inside the result of a field; the result of the outer field \
                         holds the inner one's result as plain inlines",
                    ));
                }
                checker.set_in_field_result(true);
                field.check(checker)?;
                checker.set_in_field_result(false);
                Ok(())
            }
        }
    }
}

// A field's result is walked into for its objects and check boxes only, one field deep: a
// validated result holds no field, and a document that was not validated cannot make the walk
// recurse deeply. Drawing objects hold blocks only in a text box, which holds no text box
// (`Clamper::enter_text_box`), so walking them is bounded.
impl Clamp for Inline {
    fn clamp(&mut self, clamper: &mut Clamper) {
        match self {
            Self::CheckBox { size, .. } => clamp_check_box(size, clamper),
            Self::Object(object) => object.clamp(clamper),
            Self::Anchored(object) => object.clamp(clamper),
            Self::Field(field) => {
                clamper.enter("result");
                for (index, inline) in field.result.iter_mut().enumerate() {
                    clamper.enter_index(index);
                    match inline {
                        Self::CheckBox { size, .. } => clamp_check_box(size, clamper),
                        Self::Object(object) => object.clamp(clamper),
                        Self::Anchored(object) => object.clamp(clamper),
                        _ => {}
                    }
                    clamper.leave();
                }
                clamper.leave();
            }
            _ => {}
        }
    }
}

/// Brings the size of a check box, if it has one of its own, within the limits of font sizes.
fn clamp_check_box(size: &mut Option<Pt>, clamper: &mut Clamper) {
    if let Some(size) = size {
        clamper.enter("size");
        rules::font_size(size, clamper);
        clamper.leave();
    }
}

/// What a break ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BreakKind {
    /// The line: the text after it starts a new line of the same paragraph. Its
    /// [`BreakClear`] says whether that line also moves below floating objects.
    Line(BreakClear),
    /// The page.
    Page,
    /// The column; on a page of one column, the page.
    Column,
}

/// Below which floating objects the line after a line break starts (`w:clear`). Only
/// [`None`](Self::None) is laid out yet: the line after the break starts right below it,
/// beside the floating objects as any line does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BreakClear {
    /// None: the next line starts right below.
    #[default]
    None,
    /// Those on the left.
    Left,
    /// Those on the right.
    Right,
    /// All of them.
    All,
}

ir_struct! {
    /// A field: the result the document stores for it, and for the fields the layout
    /// computes, what to compute.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Field {
        /// What the field is.
        ref kind: FieldKind => with_kind;
        /// The result the document stores, shown for the fields the layout does not
        /// compute. It holds no fields: the result of a field inside it is part of it as
        /// plain inlines.
        vec result: Inline => with_result;
        /// How a computed number is written, from the field's `\*` switch; `None` takes the
        /// section's page number format.
        ref format: Option<NumberFormat> => with_format;
        /// The case a computed value is written in, from the field's case switches.
        copy case: FieldCase => with_case;
        /// The formatting of a computed value.
        copy style: RunStyleId => with_style;
    }
}

/// The case a field's general formatting switches give the value the layout computes
/// (ECMA-376 Part 1, §17.16.4.3): `\* Upper`, `\* Lower`, `\* FirstCap` or `\* Caps`, or
/// what several of them make of it in turn ([`then`](Self::then)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldCase {
    /// As the number format writes it.
    #[default]
    AsWritten,
    /// All in capitals (`\* Upper`).
    Upper,
    /// All in small letters (`\* Lower`).
    Lower,
    /// The first letter a capital (`\* FirstCap`).
    FirstCap,
    /// The first letter of each word a capital (`\* Caps`).
    Caps,
    /// The first letter a capital, all others small (`\* Lower \* FirstCap`).
    LowerFirstCap,
    /// The first letter of each word a capital, all others small (`\* Lower \* Caps`).
    LowerCaps,
}

impl FieldCase {
    /// The case text has that is put into this case and then into `next`, as a field with
    /// several case switches applies them in their order. A case that sets every letter
    /// replaces the one before it, so "ß" stays under [`Upper`](Self::Upper) and then
    /// [`Lower`](Self::Lower), though capitals write it "SS"; what Word writes there is not
    /// known.
    ///
    /// ```
    /// use officewright_layout::ir::FieldCase;
    ///
    /// assert_eq!(FieldCase::Lower.then(FieldCase::FirstCap), FieldCase::LowerFirstCap);
    /// assert_eq!(FieldCase::Lower.then(FieldCase::Upper), FieldCase::Upper);
    /// ```
    #[must_use]
    pub fn then(self, next: Self) -> Self {
        match (self, next) {
            (_, Self::AsWritten) => self,
            // These two set every letter, and capitals stay capitals under the others.
            (_, Self::Upper | Self::Lower | Self::LowerFirstCap | Self::LowerCaps) => next,
            (Self::AsWritten, _) => next,
            (Self::Upper, _) => self,
            (Self::Lower, Self::FirstCap) => Self::LowerFirstCap,
            (Self::Lower | Self::LowerFirstCap | Self::LowerCaps, Self::Caps) => Self::LowerCaps,
            // Each word's capital takes in that of the first one.
            (Self::FirstCap | Self::Caps, Self::Caps) | (Self::Caps, Self::FirstCap) => Self::Caps,
            (Self::FirstCap | Self::LowerFirstCap | Self::LowerCaps, Self::FirstCap) => self,
        }
    }
}

impl Field {
    /// A field of this kind, with no stored result, written in this style.
    pub fn new(kind: FieldKind, style: RunStyleId) -> Self {
        Self {
            kind,
            result: Vec::new(),
            format: None,
            case: FieldCase::AsWritten,
            style,
        }
    }
}

/// Where a link goes ([`Inline::LinkStart`]).
///
/// ```
/// use std::sync::Arc;
///
/// use officewright_core::PageSize;
/// use officewright_layout::ir::{
///     Document, Inline, LinkTarget, PageSetup, Paragraph, RunStyle, Section,
/// };
///
/// let mut document = Document::default();
/// let style = document.add_run_style(RunStyle::default());
/// // "the terms" goes to the heading that the bookmark "Terms" starts; "our site" and
/// // "write to us" go to one URI, which their links share.
/// let site = Arc::new(LinkTarget::Uri("https://example.com/".into()));
/// let text = Paragraph::new(style).with_inlines([
///     Inline::text("See ", style),
///     Inline::link_start(LinkTarget::Bookmark("Terms".into())),
///     Inline::text("the terms", style),
///     Inline::link_end(),
///     Inline::text(" and ", style),
///     Inline::link_start(Arc::clone(&site)),
///     Inline::text("our site", style),
///     Inline::link_end(),
///     Inline::text(", or ", style),
///     Inline::link_start(site),
///     Inline::text("write to us", style),
///     Inline::link_end(),
/// ]);
/// let heading =
///     Paragraph::new(style).with_inlines([Inline::bookmark("Terms"), Inline::text("Terms", style)]);
/// document.add_section(
///     Section::new(PageSetup::new(PageSize::A4)).with_blocks([text.into(), heading.into()]),
/// );
/// assert!(document.validate().is_ok());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LinkTarget {
    /// A URI, such as `https://example.com/` or `mailto:office@example.com`, as the
    /// document gives it.
    Uri(String),
    /// The bookmark of this name ([`Inline::Bookmark`]) in the document.
    Bookmark(String),
}

/// What a field is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldKind {
    /// `PAGE`: the number of the page.
    Page,
    /// `NUMPAGES`: the number of pages in the document.
    NumPages,
    /// `SECTIONPAGES`: the number of pages in the section.
    SectionPages,
    /// Any other field, by its name, such as `DATE`. It shows its stored result.
    Other(String),
}

no_rules!(BreakKind, BreakClear, FieldKind, FieldCase);
