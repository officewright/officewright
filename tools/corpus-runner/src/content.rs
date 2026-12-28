//! What a document holds that the first release does not lay out (plan 1.3, the parts of
//! phase 2 it leaves out, and what phase 1 lays out otherwise and reports), found in its
//! markup. Gate row 11 asks the layout's report of every rendered document to name each
//! kind it holds, so that a user knows why our PDF differs from Word's.
//!
//! Only the stories Word shows are read: the body, the headers and footers in effect for
//! each section (a section's own of each kind and type, else the previous section's;
//! first-page ones only for a section with a title page of its own, even-page ones with
//! `w:evenAndOddHeaders`), the footnotes and the endnotes; not the styles, so content a style
//! gives is not found. Deleted text, the formatting a revision replaced, the fallbacks of
//! Markup Compatibility, and what groups of shapes, canvases and objects shown by a drawing
//! hold, which the translation leaves out whole, are skipped. So is what Word hides, which
//! the translation leaves out without an entry: the drawings, VML drawings and embedded
//! objects of hidden runs and their right-to-left text, which the layout skips before it
//! reports it, and a paragraph hidden whole, its mark and every run hidden, with
//! all it holds but its section's properties (of such a paragraph the translation still names
//! its first text frame and right-to-left text and every ruby, which the scan does not ask
//! for). A paragraph mark's `w:rtl` is not asked for either: it reaches only the text of a
//! list label and of a simple field that holds no result, which the layout reports where it
//! draws one. Nor is a run's `w:rtl` that Markup Compatibility wraps inside the run. Hidden
//! is text whose `w:vanish` is on, as the translation reads it from the run, its character
//! style, its paragraph's style and the document defaults. A table style's value is not read,
//! though the translation applies it in cells: text a table style alone hides is still
//! counted, and a drawing whose hiding a table style turns off in a cell is not. Transitional
//! and Strict names are read alike.

use std::collections::{BTreeMap, BTreeSet};

use officewright_opc::xml::{Event, Input, Name, NsId, Reader, StartTag};
use officewright_opc::{Limits, Package, Part, PartName};

/// The kinds of content, each with the words of which an entry of the layout's report
/// about it names one, in lower case: words of the messages the layout and the translation
/// write for it, specific enough not to be found in a message about something else.
pub const KINDS: [(&str, &[&str]); 22] = [
    (
        "chart",
        &["a chart is left out", "a drawing that shows no picture"],
    ),
    ("SmartArt", &["a drawing that shows no picture"]),
    (
        "shape",
        &[
            "a drawing that shows no picture",
            "a vml drawing",
            "a group of vml shapes",
        ],
    ),
    ("embedded object", &["an embedded object"]),
    ("equation", &["an equation is left out"]),
    // Formats other than PNG, JPEG, EMF and WMF (`DRAWN`) are drawn as grey boxes.
    ("picture format", &["format are drawn as grey boxes"]),
    // Text in columns is laid out, but in one where a continuous section break joins it to
    // another section or endnotes follow it; after columns that are laid out such a section
    // starts a new page.
    (
        CONTINUOUS_IN_COLUMNS,
        &[
            "text in columns that a continuous section break joins",
            "text in columns that endnotes follow",
            "or after columns, starts on a new page",
        ],
    ),
    (
        "document grid",
        &["the document grid", "on a document grid"],
    ),
    ("line numbers", &["line numbers (w:lnnumtype)"]),
    ("page borders", &["page borders (w:pgborders)"]),
    // Phase 1 lays out text frames as ordinary paragraphs, and in the text flow the floating
    // tables that have no paragraph after them or that hold the reference of a footnote, and
    // reports both.
    (
        "text frame",
        &["a text frame (w:framepr)", "a drop cap (w:framepr)"],
    ),
    (
        "floating table",
        &["floating tables are laid out in the text"],
    ),
    ("vertical alignment", &["whatever its vertical alignment"]),
    // Text wrapping the layout does not lay out: around the floating objects of headers,
    // footers, footnotes, the continuation separator and notice of endnotes, table cells and
    // text boxes, tight or through without a wrapping polygon the layout goes around
    // (`OUTLINE_POINTS`), and around a floating object the translation leaves out. An entry
    // may say instead that the object is not drawn at all.
    (
        "text wrapping",
        &[
            "text does not wrap around floating objects",
            "text does not wrap around the floating objects of headers, footers and notes",
            "text wrapped tight or through a floating object",
            "floating objects in table cells are not drawn",
            "floating objects in text boxes are not drawn",
        ],
    ),
    (
        "vertical text",
        &[
            "vertical text in table cells",
            "vertical text (w:textdirection)",
            "vertical text in a text box",
        ],
    ),
    ("rotated text box", &["a turned text box"]),
    ("linked text box", &["a chain of linked text boxes"]),
    // A horizontal text whose lines run past the sides of the box: how the layout places them,
    // and that it does not widen a frame fitted to them, no reference shows yet.
    (
        "text box without wrapping",
        &["the text of a text box that does not wrap it"],
    ),
    // Tables and floating objects in a text box: basic text boxes hold paragraphs only.
    (
        "text box content",
        &["tables in text boxes", "floating objects in text boxes"],
    ),
    (
        "right-to-left text",
        &[
            "right-to-left text is laid out",
            "a right-to-left paragraph",
            "right-to-left tables",
        ],
    ),
    ("ruby", &["ruby"]),
    ("text fitting", &["text fitting"]),
];

/// The kind of a continuous section in several columns, or after a section in several.
const CONTINUOUS_IN_COLUMNS: &str = "continuous section in columns";

/// The words of which an entry about content of `kind` names one; `None` for a kind this
/// runner does not know, from a report of another version.
pub fn words(kind: &str) -> Option<&'static [&'static str]> {
    KINDS
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, words)| *words)
}

/// Whether an entry's message names content of the kind with these words.
pub fn names(message: &str, words: &[&str]) -> bool {
    let message = message.to_lowercase();
    words.iter().any(|word| message.contains(word))
}

/// What the scan of a document finds.
#[derive(Debug, PartialEq)]
pub struct Scanned {
    /// The kinds of content, in the order of [`KINDS`].
    pub kinds: Vec<String>,
    /// The header and footer stories of Word's formatting export (`first-page-header`,
    /// `even-pages-footer`, ...) of a kind and type no section shows. A story of a type that
    /// some section shows is not listed even where a page shows some or none of its headers:
    /// a later section's own first-page header without a title page of its own, the default
    /// header of a one-page section with a title page, the even-page header of a one-page
    /// document.
    pub stories_not_shown: Vec<String>,
    /// The names of the bookmarks of all its parts, whether a page shows them or not; `None`
    /// when one of the parts cannot be read.
    pub bookmarks: Option<BTreeSet<String>>,
}

/// What the Word document at `path` holds.
pub fn scan(path: &std::path::Path) -> Result<Scanned, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    scan_bytes(bytes)
}

/// The content types of the main document part, without parameters.
const MAIN: [&str; 4] = [
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
    "application/vnd.ms-word.document.macroEnabled.main+xml",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
    "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
];

/// The content type of the endnotes part.
const ENDNOTES: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml";

/// The content types of the notes parts.
const NOTES: [&str; 2] = [
    "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml",
    ENDNOTES,
];

/// The content type of a part, without parameters.
fn content_type<'p>(part: &Part<'p>) -> Option<&'p str> {
    part.content_type()
        .and_then(|kind| kind.split(';').next())
        .map(str::trim)
}

/// The stories of Word's formatting export of each kind and type of header and footer.
const STORY_NAMES: [(&str, &str, &str); 6] = [
    ("header", "default", "primary-header"),
    ("header", "first", "first-page-header"),
    ("header", "even", "even-pages-header"),
    ("footer", "default", "primary-footer"),
    ("footer", "first", "first-page-footer"),
    ("footer", "even", "even-pages-footer"),
];

/// What a package's stories hold.
pub fn scan_bytes(bytes: Vec<u8>) -> Result<Scanned, String> {
    let limits = Limits::new();
    let package = Package::from_bytes(bytes, &limits).map_err(|error| error.to_string())?;
    let main = package
        .parts()
        .find(|part| content_type(part).is_some_and(|kind| MAIN.contains(&kind)))
        .ok_or("the package has no main document part")?;
    let mut found = BTreeSet::new();
    let mut sections = Sections::default();
    let hiding = hiding(&main, &limits)?;
    scan_part(&main, &limits, &hiding, &mut found, Some(&mut sections))
        .map_err(|error| format!("{}: {error}", main.name()))?;
    if sections.continuous_in_columns() {
        found.insert(CONTINUOUS_IN_COLUMNS);
    }
    let even = even_and_odd_headers(&main, &limits)?;
    // Each section shows the headers and footers in effect for it: its own of each kind
    // and type, else the previous section's; a first-page one only with a title page of
    // its own, even-page ones only with w:evenAndOddHeaders.
    let mut current: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    let mut shown_types: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut shown: Vec<PartName> = Vec::new();
    for section in &sections.read {
        for (kind, which, id) in &section.references {
            current.insert((kind.as_str(), which.as_str()), id.as_str());
        }
        for (&(kind, which), id) in &current {
            let shows = match which {
                "first" => section.title_page,
                "even" => even,
                _ => true,
            };
            if !shows {
                continue;
            }
            shown_types.insert((kind, which));
            let target = main
                .relationships()
                .get(id)
                .and_then(|rel| rel.target_part());
            if let Some(target) = target {
                if !shown.contains(&target) {
                    shown.push(target);
                }
            }
        }
    }
    let notes = package
        .parts()
        .filter(|part| content_type(part).is_some_and(|kind| NOTES.contains(&kind)));
    let stories = shown
        .iter()
        .filter_map(|name| package.part(name))
        .chain(notes);
    for part in stories {
        scan_part(&part, &limits, &hiding, &mut found, None)
            .map_err(|error| format!("{}: {error}", part.name()))?;
    }
    Ok(Scanned {
        kinds: KINDS
            .iter()
            .filter(|(name, _)| found.contains(name))
            .map(|(name, _)| (*name).to_owned())
            .collect(),
        stories_not_shown: STORY_NAMES
            .iter()
            .filter(|(kind, which, _)| !shown_types.contains(&(*kind, *which)))
            .map(|(_, _, story)| (*story).to_owned())
            .collect(),
        bookmarks: bookmarks(&package, &limits),
    })
}

/// The names of the bookmarks of the package, every alternative of Markup Compatibility
/// included; `None` when one of its parts cannot be read. The library finds a header or a note
/// by its relationship, whatever its content type, so every part whose type ends in `xml` is
/// read, and every part without a type.
fn bookmarks(package: &Package, limits: &Limits) -> Option<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let parts = package.parts().filter(|part| {
        content_type(part).is_none_or(|kind| kind.to_ascii_lowercase().ends_with("xml"))
    });
    for part in parts {
        let bytes = part.read().ok()?;
        let input = Input::decode(&bytes).ok()?;
        let mut reader = input.reader(limits);
        let names = Names::new(&mut reader);
        while let Some(event) = reader.read_event().ok()? {
            if let Event::Start(tag) = event {
                if names.is_w(&tag.name()) && tag.name().local() == "bookmarkStart" {
                    found.extend(w_value(&tag, &names, "name").map(str::to_owned));
                }
            }
        }
    }
    Some(found)
}

/// The body's sections in order.
#[derive(Default)]
struct Sections {
    read: Vec<Section>,
    /// Whether the paragraph being read is the last of the section read last.
    in_last_paragraph: bool,
}

impl Sections {
    /// Notes, at the start tag of element `local` of the body, whether a page or column
    /// break ends the section whose last paragraph is being read.
    fn note_break(&mut self, local: &str, tag: &StartTag, names: &Names) {
        if local == "p" {
            self.in_last_paragraph = false;
        }
        let Some(section) = self.read.last_mut().filter(|_| self.in_last_paragraph) else {
            return;
        };
        match local {
            "br" => {
                let kind = w_value(tag, names, "type");
                section.ends_with_break = matches!(kind, Some("page" | "column"));
            }
            "t" | "tab" | "sym" | "drawing" | "pict" | "object" => section.ends_with_break = false,
            _ => {}
        }
    }

    /// Whether a continuous section is in several columns or follows a section that is, but
    /// for one after a page or column break: where the break makes the new page, the section
    /// stands as in Word, and the layout reports nothing. After a column break that only ends
    /// a column it does, which this scan does not ask for.
    fn continuous_in_columns(&self) -> bool {
        self.read
            .iter()
            .zip(self.read.iter().skip(1))
            .any(|(before, section)| {
                section.continuous
                    && !before.ends_with_break
                    && (before.columns() > 1 || section.columns() > 1)
            })
    }
}

/// What the scan keeps of a section's properties.
#[derive(Default)]
struct Section {
    /// The headers and footers it names, as (`header` or `footer`, `w:type`, relationship
    /// id).
    references: Vec<(String, String, String)>,
    title_page: bool,
    /// It starts where the section before ends (`w:type`).
    continuous: bool,
    /// `w:cols/@w:num`, 0 where it gives no number the reader takes.
    count: u16,
    /// Its columns are of the widths of their `w:col` (`w:equalWidth` off).
    own_widths: bool,
    /// How many `w:col` it has.
    widths: usize,
    /// A page or column break is the last thing in it.
    ends_with_break: bool,
}

impl Section {
    /// How many columns its text is in, as the translation and the layout count them.
    fn columns(&self) -> usize {
        let count = usize::from(self.count);
        match self.widths {
            widths if !self.own_widths || widths == 0 => count.max(1),
            widths if count == 0 => widths,
            widths => widths.min(count),
        }
    }
}

/// The relationship types of the settings part.
const SETTINGS: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings",
    "http://purl.oclc.org/ooxml/officeDocument/relationships/settings",
];

/// Whether the settings turn on even-page headers and footers (`w:evenAndOddHeaders`).
fn even_and_odd_headers(main: &Part, limits: &Limits) -> Result<bool, String> {
    let Some(settings) = main
        .relationships()
        .iter()
        .filter(|rel| SETTINGS.contains(&rel.relationship_type()))
        .find_map(|rel| rel.target_part())
        .and_then(|name| main.package().part(&name))
    else {
        return Ok(false);
    };
    let bytes = settings.read().map_err(|error| error.to_string())?;
    let input = Input::decode(&bytes).map_err(|error| error.to_string())?;
    let mut reader = input.reader(limits);
    let names = Names::new(&mut reader);
    while let Some(event) = reader.read_event().map_err(|error| error.to_string())? {
        if let Event::Start(tag) = event {
            if names.is_w(&tag.name()) && tag.name().local() == "evenAndOddHeaders" {
                return Ok(on(w_value(&tag, &names, "val")));
            }
        }
    }
    Ok(false)
}

/// The relationship types of the styles part.
const STYLES: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
    "http://purl.oclc.org/ooxml/officeDocument/relationships/styles",
];

/// The styles whose children Word ignores, as officewright-doc reads them: they give
/// nothing and are based on no style.
const IGNORED_STYLES: [&str; 3] = ["NoList", "DefaultParagraphFont", "TableNormal"];

/// Hidden text (`w:vanish`) as the styles give it, read as the translation reads it: the
/// document defaults' value, and each paragraph and character style's own, else the first
/// up its `w:basedOn` chain. A table style's is not read.
#[derive(Default)]
struct Hiding {
    defaults: Option<bool>,
    /// By style id, the paragraph styles' and the character styles'.
    paragraph: BTreeMap<String, Option<bool>>,
    character: BTreeMap<String, Option<bool>>,
    /// The default paragraph style's: the last paragraph style marked default.
    default_paragraph: Option<bool>,
}

/// What a run or a paragraph mark gives of hidden text: its character style's value
/// (`w:rStyle`) and its own (`w:vanish`).
#[derive(Clone, Copy, Default)]
struct Hides {
    style: Option<bool>,
    own: Option<bool>,
}

impl Hiding {
    /// The value of the paragraph style that `w:pStyle` names, else of the default
    /// paragraph style.
    fn paragraph_style(&self, id: Option<&str>) -> Option<bool> {
        match id.and_then(|id| self.paragraph.get(id)) {
            Some(value) => *value,
            None => self.default_paragraph,
        }
    }

    /// The value of the character style that `w:rStyle` names.
    fn character_style(&self, id: Option<&str>) -> Option<bool> {
        id.and_then(|id| self.character.get(id)).copied().flatten()
    }

    /// Whether text is hidden whose paragraph style gives `paragraph`: its own value sets
    /// it, and each style whose value differs from the document defaults' turns that over
    /// (ECMA-376 Part 1, §17.7.3; MS-OI29500 §17.7.3(a), (b)), as officewright-doc
    /// combines toggle properties.
    fn hides(&self, paragraph: Option<bool>, hides: Hides) -> bool {
        let default = self.defaults.unwrap_or(false);
        let turns = [paragraph, hides.style]
            .into_iter()
            .flatten()
            .filter(|value| *value != default)
            .count();
        hides.own.unwrap_or(default ^ (turns % 2 == 1))
    }
}

/// The kinds of styles that hidden text depends on.
#[derive(Clone, Copy, PartialEq)]
enum StyleKind {
    Paragraph,
    Character,
    Other,
}

/// A style, as far as hidden text goes.
struct Style {
    id: String,
    kind: StyleKind,
    based_on: Option<String>,
    default: bool,
    vanish: Option<bool>,
}

/// Where the reading of the styles part is.
enum InStyles {
    Root,
    Defaults,
    RunDefaults,
    DefaultRun,
    Style,
    StyleRun,
    Other,
}

/// Hidden text as the styles part of the main part gives it.
fn hiding(main: &Part, limits: &Limits) -> Result<Hiding, String> {
    let Some(part) = main
        .relationships()
        .iter()
        .filter(|rel| STYLES.contains(&rel.relationship_type()))
        .find_map(|rel| main.package().part(&rel.target_part()?))
    else {
        return Ok(Hiding::default());
    };
    let fail = |error: officewright_opc::Error| format!("{}: {error}", part.name());
    let bytes = part.read().map_err(fail)?;
    let input = Input::decode(&bytes).map_err(fail)?;
    let mut reader = input.reader(limits);
    let names = Names::new(&mut reader);
    let mut open: Vec<InStyles> = Vec::new();
    let mut styles: Vec<Style> = Vec::new();
    let mut defaults = None;
    let mut defaults_read = false;
    while let Some(event) = reader.read_event().map_err(fail)? {
        match event {
            // Only these paths are read, so the formatting a revision replaced
            // (w:rPrChange) and what Markup Compatibility holds are not.
            Event::Start(tag) => {
                let name = tag.name();
                let local = if names.is_w(&name) { name.local() } else { "" };
                let at = match (open.last(), local) {
                    (None, _) => InStyles::Root,
                    // Only the first w:docDefaults counts.
                    (Some(InStyles::Root), "docDefaults") if !defaults_read => {
                        defaults_read = true;
                        InStyles::Defaults
                    }
                    (Some(InStyles::Defaults), "rPrDefault") => InStyles::RunDefaults,
                    (Some(InStyles::RunDefaults), "rPr") => InStyles::DefaultRun,
                    (Some(InStyles::DefaultRun), "vanish") => {
                        defaults = on_off(&tag, &names);
                        InStyles::Other
                    }
                    (Some(InStyles::Root), "style") => {
                        match w_value(&tag, &names, "styleId").filter(|id| !id.is_empty()) {
                            Some(id) => {
                                styles.push(Style {
                                    id: id.to_owned(),
                                    // Without w:type, or with one not valid, a paragraph
                                    // style.
                                    kind: match w_value(&tag, &names, "type") {
                                        Some("character") => StyleKind::Character,
                                        Some("table" | "numbering") => StyleKind::Other,
                                        _ => StyleKind::Paragraph,
                                    },
                                    based_on: None,
                                    default: w_value(&tag, &names, "default")
                                        .and_then(on_off_value)
                                        .unwrap_or(false),
                                    vanish: None,
                                });
                                InStyles::Style
                            }
                            None => InStyles::Other,
                        }
                    }
                    (Some(InStyles::Style), "basedOn") => {
                        if let Some(style) = styles.last_mut() {
                            if style.based_on.is_none() {
                                style.based_on = w_value(&tag, &names, "val").map(str::to_owned);
                            }
                        }
                        InStyles::Other
                    }
                    (Some(InStyles::Style), "rPr") => InStyles::StyleRun,
                    (Some(InStyles::StyleRun), "vanish") => {
                        if let Some(style) = styles.last_mut() {
                            style.vanish = on_off(&tag, &names);
                        }
                        InStyles::Other
                    }
                    _ => InStyles::Other,
                };
                open.push(at);
            }
            Event::End(_) => {
                open.pop();
            }
            _ => {}
        }
    }
    // Styles are looked up by id, the first of an id winning.
    let mut by_id: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, style) in styles.iter().enumerate() {
        by_id.entry(style.id.as_str()).or_insert(index);
    }
    let values = chain_values(&styles, &by_id);
    let value = |index: usize| values.get(index).copied().flatten();
    let of_kind = |kind: StyleKind| {
        by_id
            .iter()
            .filter(|(_, index)| styles.get(**index).is_some_and(|style| style.kind == kind))
            .map(|(id, index)| ((*id).to_owned(), value(*index)))
            .collect()
    };
    Ok(Hiding {
        defaults,
        paragraph: of_kind(StyleKind::Paragraph),
        character: of_kind(StyleKind::Character),
        default_paragraph: styles
            .iter()
            .rposition(|style| style.kind == StyleKind::Paragraph && style.default)
            .and_then(value),
    })
}

/// The value of `w:vanish` each style gives with the styles it is based on: its own, else
/// the first up its `w:basedOn` chain, as officewright-doc reads them. A `w:basedOn` that
/// names no style of the same kind ends the chain, the styles whose children Word ignores
/// give nothing and are based on none, and a style on a cycle of `w:basedOn`, which Word
/// does not allow, gives its own value only.
fn chain_values(styles: &[Style], by_id: &BTreeMap<&str, usize>) -> Vec<Option<bool>> {
    let read = |index: usize| {
        styles
            .get(index)
            .filter(|style| !IGNORED_STYLES.contains(&style.id.as_str()))
    };
    let own = |index: usize| read(index).and_then(|style| style.vanish);
    let parent = |index: usize| {
        let style = read(index)?;
        let parent = *by_id.get(style.based_on.as_deref()?)?;
        (styles.get(parent)?.kind == style.kind).then_some(parent)
    };
    // Each style's value once worked out.
    let mut values: Vec<Option<Option<bool>>> = vec![None; styles.len()];
    for index in 0..styles.len() {
        // The styles up the chain not worked out yet, from this one.
        let mut path = Vec::new();
        let mut seen = BTreeSet::new();
        let mut above = None;
        let mut current = Some(index);
        while let Some(style) = current {
            if let Some(value) = values.get(style).copied().flatten() {
                above = value;
                break;
            }
            if !seen.insert(style) {
                let from = path.iter().position(|&other| other == style).unwrap_or(0);
                for &on_cycle in path.get(from..).unwrap_or_default() {
                    if let Some(slot) = values.get_mut(on_cycle) {
                        *slot = Some(own(on_cycle));
                    }
                }
                above = own(style);
                path.truncate(from);
                break;
            }
            path.push(style);
            current = parent(style);
        }
        for &style in path.iter().rev() {
            above = own(style).or(above);
            if let Some(slot) = values.get_mut(style) {
                *slot = Some(above);
            }
        }
    }
    values.into_iter().map(Option::flatten).collect()
}

const W: [&str; 2] = [
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
];
const A: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://purl.oclc.org/ooxml/drawingml/main",
];
const WP: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
];
const M: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/math",
    "http://purl.oclc.org/ooxml/officeDocument/math",
];
const R: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];
const WPS: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const WPG: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
const WPC: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas";
const V: &str = "urn:schemas-microsoft-com:vml";
const W10: &str = "urn:schemas-microsoft-com:office:word";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const O: &str = "urn:schemas-microsoft-com:office:office";
const CHARTS: [&str; 3] = [
    "http://schemas.openxmlformats.org/drawingml/2006/chart",
    "http://purl.oclc.org/ooxml/drawingml/chart",
    "http://schemas.microsoft.com/office/drawing/2014/chartex",
];
const DIAGRAMS: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/diagram",
    "http://purl.oclc.org/ooxml/drawingml/diagram",
];
const PICTURES: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/picture",
    "http://purl.oclc.org/ooxml/drawingml/picture",
];

/// The VML elements that draw a shape.
const VML_SHAPES: [&str; 8] = [
    "shape",
    "rect",
    "roundrect",
    "oval",
    "line",
    "polyline",
    "arc",
    "curve",
];

/// The picture formats the layout draws: of EMF and WMF pictures what the report does not
/// name.
const DRAWN: [&str; 9] = [
    "image/png",
    "image/x-png",
    "image/jpeg",
    "image/jpg",
    "image/pjpeg",
    "image/x-emf",
    "image/emf",
    "image/x-wmf",
    "image/wmf",
];

/// The text directions of horizontal lines (`w:textDirection`): Transitional `lrTb`, Strict
/// `tb`, and those with East Asian characters turned, `lrTbV` and `tbV`.
const HORIZONTAL: [&str; 4] = ["lrTb", "tb", "lrTbV", "tbV"];

/// The namespaces a part's names are compared with, Transitional and Strict.
struct Names {
    w: [NsId; 2],
    a: [NsId; 2],
    wp: [NsId; 2],
    m: [NsId; 2],
    r: [NsId; 2],
    wps: NsId,
    wpg: NsId,
    wpc: NsId,
    v: NsId,
    w10: NsId,
    mc: NsId,
    o: NsId,
}

impl Names {
    fn new(reader: &mut Reader) -> Self {
        let mut both = |uris: [&str; 2]| [reader.intern(uris[0]), reader.intern(uris[1])];
        let (w, a, wp, m, r) = (both(W), both(A), both(WP), both(M), both(R));
        Names {
            w,
            a,
            wp,
            m,
            r,
            wps: reader.intern(WPS),
            wpg: reader.intern(WPG),
            wpc: reader.intern(WPC),
            v: reader.intern(V),
            w10: reader.intern(W10),
            mc: reader.intern(MC),
            o: reader.intern(O),
        }
    }

    fn is_w(&self, name: &Name) -> bool {
        in_any(name, &self.w)
    }
}

/// Whether a name is in one of the namespaces.
fn in_any(name: &Name, namespaces: &[NsId]) -> bool {
    namespaces.iter().any(|ns| name.namespace() == Some(*ns))
}

/// An attribute of a tag in one of the namespaces.
fn attribute<'t>(tag: &'t StartTag, namespaces: &[NsId], local: &str) -> Option<&'t str> {
    namespaces
        .iter()
        .find_map(|ns| tag.attribute(Some(*ns), local))
}

/// An open element the scan keeps: what the kinds that depend on its content need.
enum Open {
    /// A DrawingML shape: whether it holds a text box, whether it is turned, whether it is a
    /// straight line, which the layout draws, and whether its horizontal text does not wrap.
    Shape {
        text: bool,
        turned: bool,
        line: bool,
        unwrapped: bool,
    },
    /// A VML shape outside an embedded object: whether it holds a text box or a picture,
    /// whether its style turns it, and what that says of the wrapping of its text
    /// ([`unwrapped`]).
    Vml {
        text: bool,
        picture: bool,
        turned: bool,
        unwrapped: Option<bool>,
        /// Its `id` and `o:spid`, which a box that is in no chain names as its next.
        names: [Option<String>; 2],
        /// Whether the body's text wraps around it square or top and bottom, or tight or
        /// through around the polygon of its `wrapcoords`, which the layout lays out where
        /// it draws the shape.
        wraps: bool,
        /// Whether it has a wrapping polygon the layout goes around (`wrapcoords`,
        /// [`usable_wrapcoords`]).
        polygon: bool,
        /// Whether it is a line or a horizontal rule (a `v:rect` with `o:hr`), which the
        /// layout draws.
        drawn: bool,
    },
    /// A floating DrawingML object: whether the body's text wraps around it square or top
    /// and bottom, which the layout lays out where it draws the object, and whether it
    /// does: a picture or a text box; whether it wraps tight or through, which the layout
    /// lays out around its `wp:wrapPolygon` where that is one it goes around
    /// ([`OUTLINE_POINTS`]); the polygon's points so far, none while there is no polygon
    /// or once one of its points is not one the reader takes; and whether it is a line,
    /// whose polygon the translation does not pass, so that text goes around its frame.
    /// Marked hidden by its `wp:docPr`, it shows nothing in Word and the translation leaves
    /// it out with no entry, so the kinds found from its start are taken back: `before`
    /// holds those found until then.
    Anchor {
        wraps: bool,
        drawn: bool,
        outline: bool,
        polygon: Option<Polygon>,
        line: bool,
        /// Whether the last wrap element's polygon has been read.
        polygons: bool,
        hidden: bool,
        before: BTreeSet<&'static str>,
    },
    /// A DrawingML object in the line: whether it is a picture or a text box, which the
    /// layout draws. Marked hidden by its `wp:docPr` and neither, it shows nothing in Word
    /// and the translation keeps its room, empty, with no entry, so the kinds found from
    /// its start are taken back: `before` holds those found until then. Not when it holds
    /// a group or a canvas (`group`), which the translation lists hidden or not.
    Inline {
        drawn: bool,
        hidden: bool,
        group: bool,
        before: BTreeSet<&'static str>,
    },
    /// An embedded object: whether it shows a VML preview picture or a drawing.
    Object { preview: bool, drawing: bool },
    /// The paragraphs of a text box.
    TextBox,
    /// The body, a header or a footer, and whether a floating table of its text still waits
    /// for the paragraph after it, which it is anchored to: past other floating tables only.
    /// The layout puts such a table at its place, and one without a paragraph in the text.
    Story { waiting: bool },
    /// A table of the text of the body, a header or a footer: whether it floats, and whether
    /// it holds the reference of a footnote, with which the layout leaves it in the text.
    StoryTable { floats: bool, note: bool },
    /// A table cell.
    Cell,
    /// A paragraph, which may be hidden whole.
    Paragraph(Paragraph),
    /// A paragraph's properties.
    ParagraphProperties,
    /// A paragraph mark's properties (`w:pPr/w:rPr`).
    MarkProperties,
    /// A run, which may be hidden.
    Run(Run),
    /// A run's properties.
    RunProperties,
    /// A section's properties, with the kinds found before them set aside while they are
    /// read, so that what they find is known.
    Section { outside: BTreeSet<&'static str> },
    /// The columns of a section.
    Columns,
    /// A section's page borders.
    PageBorders,
    /// The continuation separator or continuation notice of endnotes.
    Continuation,
    /// Anything else.
    Other,
}

/// The points of a `wp:wrapPolygon` so far: how many, and whether one is its `wp:start`.
/// As the reader, only the first polygon of the wrap element and its first `wp:start`
/// count.
#[derive(Clone, Copy, Debug, Default)]
struct Polygon {
    points: usize,
    start: bool,
}

/// How many points a wrapping polygon the layout goes around has: from 3 to the bound of
/// `officewright-layout` (`MAX_OUTLINE_POINTS`, not public), past which it goes around the
/// frame and says so.
const OUTLINE_POINTS: std::ops::RangeInclusive<usize> = 3..=1024;

/// The range of ST_Coordinate, in EMUs, as `officewright-doc` reads a polygon's
/// coordinates (whole numbers within it, in Office's space of 21600 by 21600).
const COORDINATES: std::ops::RangeInclusive<f64> = -27_273_042_329_600.0..=27_273_042_316_900.0;

/// Whether `value` is a coordinate of a wrapping polygon the reader takes: a whole number
/// within ST_Coordinate's range.
fn wrap_coordinate(value: &str) -> bool {
    value
        .parse::<i64>()
        .is_ok_and(|coordinate| COORDINATES.contains(&(coordinate as f64)))
}

/// Whether a VML `wrapcoords` list is a polygon the layout goes around: whole numbers in
/// pairs, separated by spaces or commas, as the reader takes them, of [`OUTLINE_POINTS`]
/// points.
fn usable_wrapcoords(list: &str) -> bool {
    let values: Vec<&str> = list
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|value| !value.is_empty())
        .take(2 * OUTLINE_POINTS.end() + 1)
        .collect();
    values.len() % 2 == 0
        && OUTLINE_POINTS.contains(&(values.len() / 2))
        && values.iter().all(|value| wrap_coordinate(value))
}

/// A paragraph being read. Hidden whole, its mark hidden and none of its runs shown, Word
/// shows nothing of it and the translation lists nothing for it (#666), so the kinds found
/// from its start are taken back, but for those of its section's properties, which Word
/// applies hidden or not.
struct Paragraph {
    /// What its style gives of hidden text.
    style: Option<bool>,
    mark: Hides,
    /// Whether a run that is not hidden, or an equation, which the translation lists
    /// hidden or not, shows.
    shown: bool,
    /// The kinds found until its start.
    before: BTreeSet<&'static str>,
    /// The kinds its section's properties find.
    section: BTreeSet<&'static str>,
}

/// A run being read: what its paragraph's style and its own properties give of hidden
/// text. Word shows no drawing, VML drawing or embedded object of a hidden run, and the
/// translation leaves them out without an entry (`word-rules/E-hidden-pictures.docx`,
/// #447).
struct Run {
    paragraph: Option<bool>,
    hides: Hides,
    /// Whether its properties set right-to-left text (`w:rtl`), counted once the run is
    /// read and only if it shows: the layout skips hidden text before it reports
    /// right-to-left text (#765).
    rtl: bool,
}

/// What a start tag tells the scan to do.
enum Step {
    /// Keep the element open.
    Open(Open),
    /// Skip it with all it holds.
    Skip,
}

fn scan_part(
    part: &Part,
    limits: &Limits,
    hiding: &Hiding,
    found: &mut BTreeSet<&'static str>,
    mut sections: Option<&mut Sections>,
) -> Result<(), String> {
    let bytes = part.read().map_err(|error| error.to_string())?;
    let input = Input::decode(&bytes).map_err(|error| error.to_string())?;
    let mut reader = input.reader(limits);
    let names = Names::new(&mut reader);
    let mut open: Vec<Open> = Vec::new();
    while let Some(event) = reader.read_event().map_err(|error| error.to_string())? {
        match event {
            Event::Start(tag) => {
                let step = if skipped(&tag, &names) {
                    Step::Skip
                } else {
                    start(
                        &tag,
                        &names,
                        part,
                        hiding,
                        &mut open,
                        found,
                        sections.as_deref_mut(),
                    )
                };
                match step {
                    Step::Open(element) => open.push(element),
                    Step::Skip => reader.skip_element().map_err(|error| error.to_string())?,
                }
            }
            Event::End(_) => {
                if let Some(element) = open.pop() {
                    end(element, &mut open, hiding, found);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether the layout leaves an element out with all it holds: deleted text, the
/// formatting a revision replaced (w:pPrChange and the like), the fallbacks of Markup
/// Compatibility, and VML shape types, which only define shapes.
fn skipped(tag: &StartTag, names: &Names) -> bool {
    let name = tag.name();
    let local = name.local();
    if names.is_w(&name) {
        matches!(local, "del" | "moveFrom") || local.ends_with("Change")
    } else {
        name.is(names.mc, "Fallback") || name.is(names.v, "shapetype")
    }
}

/// Whether an on/off attribute is on: absent, or not 0, false or off.
fn on(value: Option<&str>) -> bool {
    !matches!(value, Some("0" | "false" | "off"))
}

/// An on/off value (ST_OnOff) as officewright-doc reads it: `None` when it is not one.
fn on_off_value(value: &str) -> Option<bool> {
    match value {
        "true" | "on" | "1" => Some(true),
        "false" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// An on/off property such as `w:vanish` as officewright-doc reads it: on without
/// `w:val`, and given by no value that is not one.
fn on_off(tag: &StartTag, names: &Names) -> Option<bool> {
    w_value(tag, names, "val").map_or(Some(true), on_off_value)
}

/// The value of attribute `local` of `tag` in WordprocessingML's namespace.
fn w_value<'t>(tag: &'t StartTag, names: &Names, local: &str) -> Option<&'t str> {
    attribute(tag, &names.w, local)
}

/// The value of a property of a VML style (`rotation:90;mso-next-textbox:#t2`).
fn style_property<'s>(style: &'s str, property: &str) -> Option<&'s str> {
    style.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        (name.trim().eq_ignore_ascii_case(property)).then(|| value.trim())
    })
}

/// Whether a VML style leaves the text of a box unwrapped (`mso-wrap-style`), `None` where it
/// does not say. The style of the shape goes before that of its `v:textbox`.
fn unwrapped(style: &str) -> Option<bool> {
    match style_property(style, "mso-wrap-style")? {
        "none" => Some(true),
        "square" => Some(false),
        _ => None,
    }
}

/// Whether a rotation, in DrawingML's units of 1/60,000 degree or VML's degrees (a number
/// with an optional unit such as `fd`), turns its object.
fn turns(value: &str) -> bool {
    let number: String = value
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
        .collect();
    number.parse::<f64>().is_ok_and(|turn| turn != 0.0)
}

/// Whether the part a relationship id names is a picture in a format the layout does not
/// draw.
fn undrawn_picture(part: &Part, id: &str) -> bool {
    let Some(target) = part
        .relationships()
        .get(id)
        .and_then(|rel| rel.target_part())
    else {
        return false;
    };
    let Some(kind) = part
        .package()
        .part(&target)
        .and_then(|picture| picture.content_type())
    else {
        return false;
    };
    let kind = kind.split(';').next().unwrap_or_default().trim();
    kind.starts_with("image/") && !DRAWN.contains(&kind.to_ascii_lowercase().as_str())
}

/// What a start tag shows, and the element to keep open for it.
fn start(
    tag: &StartTag,
    names: &Names,
    part: &Part,
    hiding: &Hiding,
    open: &mut [Open],
    found: &mut BTreeSet<&'static str>,
    mut sections: Option<&mut Sections>,
) -> Step {
    let name = tag.name();
    let local = name.local();
    let in_object = open
        .iter()
        .any(|element| matches!(element, Open::Object { .. }));
    let in_text_box = open.iter().any(|element| matches!(element, Open::TextBox));
    // The layout lays out text wrapped square or top and bottom around the floating
    // objects of the body (the main part, the only one read with its sections) and of
    // endnotes, which it lays out as text of the body with their separator, but not around
    // those of table cells and text boxes, nor of the continuation separator and notice of
    // endnotes, which it places on their own.
    let wrap_laid_out = (sections.is_some() || content_type(part) == Some(ENDNOTES))
        && !in_text_box
        && !open
            .iter()
            .any(|element| matches!(element, Open::Cell | Open::Continuation));
    if names.is_w(&name) {
        let parent_section = matches!(open.last(), Some(Open::Section { .. }));
        if let Some(sections) = sections.as_deref_mut() {
            sections.note_break(local, tag, names);
        }
        match local {
            "drawing" | "pict" | "object" if in_hidden_run(open, hiding) => return Step::Skip,
            "p" => {
                return Step::Open(Open::Paragraph(Paragraph {
                    style: hiding.paragraph_style(None),
                    mark: Hides::default(),
                    shown: false,
                    before: found.clone(),
                    section: BTreeSet::new(),
                }));
            }
            "pPr" if matches!(open.last(), Some(Open::Paragraph(_))) => {
                return Step::Open(Open::ParagraphProperties);
            }
            "pStyle" if matches!(open.last(), Some(Open::ParagraphProperties)) => {
                if let Some(Open::Paragraph(paragraph)) = open.iter_mut().rev().nth(1) {
                    paragraph.style = hiding.paragraph_style(w_value(tag, names, "val"));
                }
            }
            "rPr" if matches!(open.last(), Some(Open::ParagraphProperties)) => {
                return Step::Open(Open::MarkProperties);
            }
            "r" => {
                let paragraph = open
                    .iter()
                    .rev()
                    .find_map(|element| match element {
                        Open::Paragraph(paragraph) => Some(paragraph.style),
                        _ => None,
                    })
                    .unwrap_or_else(|| hiding.paragraph_style(None));
                return Step::Open(Open::Run(Run {
                    paragraph,
                    hides: Hides::default(),
                    rtl: false,
                }));
            }
            "rPr" if matches!(open.last(), Some(Open::Run(_))) => {
                return Step::Open(Open::RunProperties);
            }
            "rStyle" | "vanish" => {
                let hides = match open.last() {
                    Some(Open::RunProperties) => {
                        open.iter_mut().rev().find_map(|element| match element {
                            Open::Run(run) => Some(&mut run.hides),
                            _ => None,
                        })
                    }
                    Some(Open::MarkProperties) => {
                        open.iter_mut().rev().find_map(|element| match element {
                            Open::Paragraph(paragraph) => Some(&mut paragraph.mark),
                            _ => None,
                        })
                    }
                    _ => None,
                };
                if let Some(hides) = hides {
                    if local == "vanish" {
                        hides.own = on_off(tag, names);
                    } else {
                        hides.style = hiding.character_style(w_value(tag, names, "val"));
                    }
                }
            }
            "sectPr" => {
                if let Some(sections) = sections {
                    sections.read.push(Section::default());
                    sections.in_last_paragraph =
                        matches!(open.last(), Some(Open::ParagraphProperties));
                }
                return Step::Open(Open::Section {
                    outside: std::mem::take(found),
                });
            }
            "headerReference" | "footerReference" if parent_section => {
                let id = attribute(tag, &names.r, "id");
                let section = sections.and_then(|sections| sections.read.last_mut());
                if let (Some(section), Some(id)) = (section, id) {
                    let kind = local.trim_end_matches("Reference");
                    let which = w_value(tag, names, "type").unwrap_or("default");
                    section
                        .references
                        .push((kind.to_owned(), which.to_owned(), id.to_owned()));
                }
            }
            "titlePg" if parent_section => {
                let section = sections.and_then(|sections| sections.read.last_mut());
                if let Some(section) = section.filter(|_| on(w_value(tag, names, "val"))) {
                    section.title_page = true;
                }
            }
            "type" if parent_section => {
                if let Some(section) = sections.and_then(|sections| sections.read.last_mut()) {
                    section.continuous = w_value(tag, names, "val") == Some("continuous");
                }
            }
            "cols" if parent_section => {
                if let Some(section) = sections.and_then(|sections| sections.read.last_mut()) {
                    let count = w_value(tag, names, "num").and_then(|num| num.parse().ok());
                    section.count = count.unwrap_or_default();
                    section.own_widths = !on(w_value(tag, names, "equalWidth"));
                    section.widths = 0;
                }
                return Step::Open(Open::Columns);
            }
            "col" if matches!(open.last(), Some(Open::Columns)) => {
                if let Some(section) = sections.and_then(|sections| sections.read.last_mut()) {
                    section.widths += 1;
                }
            }
            "docGrid" if parent_section => {
                if matches!(
                    w_value(tag, names, "type"),
                    Some("lines" | "linesAndChars" | "snapToChars")
                ) {
                    found.insert("document grid");
                }
            }
            // As the translation: what Word does without w:countBy is not known.
            "lnNumType" if parent_section => {
                let count = w_value(tag, names, "countBy").and_then(|n| n.parse::<u32>().ok());
                if count.is_some_and(|count| count > 0) {
                    found.insert("line numbers");
                }
            }
            "pgBorders" if parent_section => return Step::Open(Open::PageBorders),
            "top" | "left" | "bottom" | "right" | "start" | "end"
                if matches!(open.last(), Some(Open::PageBorders)) =>
            {
                if !matches!(w_value(tag, names, "val"), Some("nil" | "none")) {
                    found.insert("page borders");
                }
            }
            "vAlign" if parent_section => {
                if matches!(
                    w_value(tag, names, "val"),
                    Some("center" | "both" | "bottom")
                ) {
                    found.insert("vertical alignment");
                }
            }
            "framePr" => {
                found.insert("text frame");
            }
            // Word ignores the position of a table in a note (MS-OI29500 §17.4.57(b)): the
            // reader leaves it out, and there is nothing to report.
            "tblpPr" if content_type(part).is_some_and(|kind| NOTES.contains(&kind)) => {}
            "tblpPr" => match open
                .iter_mut()
                .rev()
                .find(|e| matches!(e, Open::StoryTable { .. } | Open::Cell))
            {
                Some(Open::StoryTable { floats, .. }) => *floats = true,
                _ => {
                    found.insert("floating table");
                }
            },
            "textDirection" => {
                if w_value(tag, names, "val").is_some_and(|value| !HORIZONTAL.contains(&value)) {
                    found.insert("vertical text");
                }
            }
            "rtl" if matches!(open.last(), Some(Open::RunProperties)) => {
                if on(w_value(tag, names, "val")) {
                    if let Some(run) = open.iter_mut().rev().find_map(|element| match element {
                        Open::Run(run) => Some(run),
                        _ => None,
                    }) {
                        run.rtl = true;
                    }
                }
            }
            // A section's w:bidi turns its page setup, not its text.
            "bidi" | "bidiVisual" if !parent_section => {
                if on(w_value(tag, names, "val")) {
                    found.insert("right-to-left text");
                }
            }
            "ruby" => {
                found.insert("ruby");
            }
            "fitText" => {
                found.insert("text fitting");
            }
            "tcFitText" => {
                if on(w_value(tag, names, "val")) {
                    found.insert("text fitting");
                }
            }
            "object" => {
                return Step::Open(Open::Object {
                    preview: false,
                    drawing: false,
                });
            }
            // The translation leaves an object shown by a drawing out whole.
            "drawing" if in_object => {
                if let Some(Open::Object { drawing, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Object { .. }))
                {
                    *drawing = true;
                }
                return Step::Skip;
            }
            "txbxContent" => return Step::Open(Open::TextBox),
            "tbl" if in_text_box => {
                found.insert("text box content");
            }
            "hdr" | "ftr" if open.is_empty() => {
                return Step::Open(Open::Story { waiting: false });
            }
            "body" if open.len() == 1 => return Step::Open(Open::Story { waiting: false }),
            "tbl" if in_story_text(open) => {
                return Step::Open(Open::StoryTable {
                    floats: false,
                    note: false,
                });
            }
            "footnoteReference" if !in_hidden_run(open, hiding) => {
                if let Some(Open::StoryTable { note, .. }) = open
                    .iter_mut()
                    .find(|e| matches!(e, Open::StoryTable { .. }))
                {
                    *note = true;
                }
            }
            "tc" => return Step::Open(Open::Cell),
            "endnote" => {
                if matches!(
                    w_value(tag, names, "type"),
                    Some("continuationSeparator" | "continuationNotice")
                ) {
                    return Step::Open(Open::Continuation);
                }
            }
            _ => {}
        }
    } else if in_any(&name, &names.a) {
        match local {
            "graphicData" => match tag.attribute(None, "uri") {
                Some(uri) if CHARTS.contains(&uri) => {
                    found.insert("chart");
                }
                Some(uri) if DIAGRAMS.contains(&uri) => {
                    found.insert("SmartArt");
                }
                Some(uri) if PICTURES.contains(&uri) => drawn(open),
                _ => {}
            },
            "blip" => {
                if attribute(tag, &names.r, "embed").is_some_and(|id| undrawn_picture(part, id)) {
                    found.insert("picture format");
                }
            }
            // The layout draws a straight line, and the text that wraps around it.
            "prstGeom"
                if matches!(
                    tag.attribute(None, "prst"),
                    Some("line" | "straightConnector1")
                ) =>
            {
                if let Some(Open::Shape { line, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Shape { .. }))
                {
                    *line = true;
                    drawn(open);
                    if let Some(Open::Anchor { line, .. }) = open
                        .iter_mut()
                        .rev()
                        .find(|e| matches!(e, Open::Anchor { .. }))
                    {
                        *line = true;
                    }
                }
            }
            "xfrm" if tag.attribute(None, "rot").is_some_and(turns) => {
                if let Some(Open::Shape { turned, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Shape { .. }))
                {
                    *turned = true;
                }
            }
            _ => {}
        }
    } else if name.namespace() == Some(names.wps) {
        match local {
            "wsp" => {
                return Step::Open(Open::Shape {
                    text: false,
                    turned: false,
                    line: false,
                    unwrapped: false,
                });
            }
            "txbx" | "linkedTxbx" => {
                if local == "linkedTxbx" {
                    found.insert("linked text box");
                }
                if let Some(Open::Shape { text, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Shape { .. }))
                {
                    *text = true;
                }
                drawn(open);
            }
            "bodyPr" if !matches!(tag.attribute(None, "vert"), Some("horz") | None) => {
                found.insert("vertical text");
            }
            "bodyPr" if tag.attribute(None, "wrap") == Some("none") => {
                if let Some(Open::Shape { unwrapped, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Shape { .. }))
                {
                    *unwrapped = true;
                }
            }
            _ => {}
        }
    } else if name.is(names.wpg, "wgp") || name.is(names.wpc, "wpc") {
        // The translation leaves a group or a canvas out whole, with what it holds.
        found.insert("shape");
        if let Some(Open::Inline { group, .. }) = open
            .iter_mut()
            .rev()
            .find(|e| matches!(e, Open::Inline { .. }))
        {
            *group = true;
        }
        return Step::Skip;
    } else if in_any(&name, &names.wp) {
        match local {
            "wrapSquare" | "wrapTight" | "wrapThrough" | "wrapTopAndBottom" => {
                // Tight or through, the layout lays the wrapping out around the polygon that
                // follows (`wrapPolygon`); without one, the anchor's end finds it.
                let around_outline = matches!(local, "wrapTight" | "wrapThrough");
                let laid_out = wrap_laid_out
                    && (around_outline || matches!(local, "wrapSquare" | "wrapTopAndBottom"));
                match open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Anchor { .. }))
                {
                    Some(Open::Anchor {
                        wraps,
                        outline,
                        polygon,
                        polygons,
                        ..
                    }) if laid_out => {
                        // The last wrap element decides, as the reader reads it.
                        (*wraps, *outline, *polygon, *polygons) =
                            (!around_outline, around_outline, None, false);
                    }
                    _ => {
                        found.insert("text wrapping");
                    }
                }
            }
            "wrapPolygon" => {
                if let Some(Open::Anchor {
                    outline: true,
                    polygon,
                    polygons,
                    ..
                }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Anchor { .. }))
                {
                    if *polygons {
                        // The reader takes the first polygon only.
                        return Step::Skip;
                    }
                    (*polygon, *polygons) = (Some(Polygon::default()), true);
                }
            }
            "start" | "lineTo" => {
                if let Some(Open::Anchor { polygon, .. }) = open
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Open::Anchor { .. }))
                {
                    // The reader takes the first `wp:start` only.
                    if local == "start" && polygon.is_some_and(|polygon| polygon.start) {
                        return Step::Skip;
                    }
                    let point = ["x", "y"]
                        .iter()
                        .all(|axis| tag.attribute(None, axis).is_some_and(wrap_coordinate));
                    *polygon = polygon.filter(|_| point).map(|polygon| Polygon {
                        points: polygon.points + 1,
                        start: polygon.start || local == "start",
                    });
                }
            }
            "anchor" => {
                let before = found.clone();
                if in_text_box {
                    found.insert("text box content");
                }
                return Step::Open(Open::Anchor {
                    wraps: false,
                    drawn: false,
                    outline: false,
                    polygon: None,
                    line: false,
                    polygons: false,
                    hidden: false,
                    before,
                });
            }
            "inline" => {
                return Step::Open(Open::Inline {
                    drawn: false,
                    hidden: false,
                    group: false,
                    before: found.clone(),
                });
            }
            // Word shows no floating drawing whose wp:docPr is hidden (ECMA-376 Part 1,
            // §20.4.2.5; word-rules/E-hidden-drawings, cases 06 to 11), nor one in the line
            // that is neither a picture nor a text box (case 04).
            "docPr" => {
                if let Some(Open::Anchor { hidden, .. } | Open::Inline { hidden, .. }) =
                    open.last_mut()
                {
                    *hidden = matches!(tag.attribute(None, "hidden"), Some("1" | "true"));
                }
            }
            _ => {}
        }
    } else if name.is(names.w10, "wrap") {
        let kind = tag.attribute(None, "type");
        if matches!(kind, Some("square" | "tight" | "through" | "topAndBottom")) {
            let around_outline = matches!(kind, Some("tight" | "through"));
            let laid_out = wrap_laid_out;
            match open
                .iter_mut()
                .rev()
                .find(|e| matches!(e, Open::Vml { .. }))
            {
                // Lines go around their frame: the translation passes no polygon for them
                // (horizontal rules do not float).
                Some(Open::Vml {
                    wraps,
                    polygon,
                    drawn,
                    ..
                }) if laid_out && ((*polygon && !*drawn) || !around_outline) => {
                    *wraps = true;
                }
                _ => {
                    found.insert("text wrapping");
                }
            }
        }
    } else if in_any(&name, &names.m) {
        if matches!(local, "oMath" | "oMathPara") {
            found.insert("equation");
            shown(open);
        }
    } else if name.namespace() == Some(names.v) {
        if local == "group" {
            found.insert("shape");
            return Step::Skip;
        } else if VML_SHAPES.contains(&local) {
            if in_object {
                return Step::Open(Open::Other);
            }
            let style = tag.attribute(None, "style").unwrap_or_default();
            return Step::Open(Open::Vml {
                text: false,
                picture: false,
                turned: style_property(style, "rotation").is_some_and(turns),
                unwrapped: unwrapped(style),
                names: [
                    tag.attribute(None, "id").map(str::to_owned),
                    tag.attribute(Some(names.o), "spid").map(str::to_owned),
                ],
                wraps: false,
                polygon: tag
                    .attribute(None, "wrapcoords")
                    .is_some_and(usable_wrapcoords),
                drawn: local == "line"
                    || (local == "rect"
                        && matches!(tag.attribute(Some(names.o), "hr"), Some("t" | "true"))),
            });
        } else if local == "textbox" {
            let style = tag.attribute(None, "style").unwrap_or_default();
            // A box that names itself as the next is in no chain, as Word writes some
            // (business/report-hhs-usability-test-report.docx); officewright-doc reads it so.
            let (shape, by_shape) = open
                .iter()
                .rev()
                .find_map(|element| match element {
                    Open::Vml {
                        names, unwrapped, ..
                    } => Some((Some(names), *unwrapped)),
                    _ => None,
                })
                .unwrap_or_default();
            let next = style_property(style, "mso-next-textbox")
                .map(|next| next.strip_prefix('#').unwrap_or(next))
                .filter(|next| !next.is_empty());
            if next.is_some_and(|next| {
                !shape.is_some_and(|names| names.iter().flatten().any(|name| name == next))
            }) {
                found.insert("linked text box");
            }
            if style_property(style, "layout-flow").is_some_and(|flow| flow.starts_with("vertical"))
            {
                found.insert("vertical text");
            } else if by_shape.or_else(|| unwrapped(style)) == Some(true) {
                found.insert("text box without wrapping");
            }
            if let Some(Open::Vml { text, .. }) = open
                .iter_mut()
                .rev()
                .find(|e| matches!(e, Open::Vml { .. }))
            {
                *text = true;
            }
        } else if local == "imagedata" {
            if attribute(tag, &names.r, "id").is_some_and(|id| undrawn_picture(part, id)) {
                found.insert("picture format");
            }
            for element in open.iter_mut().rev() {
                match element {
                    Open::Vml { picture, .. } => {
                        *picture = true;
                        break;
                    }
                    Open::Object { preview, .. } => {
                        *preview = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    Step::Open(Open::Other)
}

/// What an element shows once its content is read; `open` holds the elements around it.
fn end(element: Open, open: &mut [Open], hiding: &Hiding, found: &mut BTreeSet<&'static str>) {
    match element {
        Open::Run(run) => {
            if !hiding.hides(run.paragraph, run.hides) {
                shown(open);
                if run.rtl {
                    found.insert("right-to-left text");
                }
            }
        }
        Open::Paragraph(paragraph) => {
            if !paragraph.shown && hiding.hides(paragraph.style, paragraph.mark) {
                *found = paragraph.before;
                found.extend(paragraph.section);
            } else if in_story_text(open) {
                // The paragraph after the floating tables that wait for one.
                if let Some(waiting) = waiting(open) {
                    *waiting = false;
                }
            }
        }
        Open::StoryTable { floats, note } => {
            if let Some(waiting) = waiting(open) {
                // A table of the text comes between a floating one and its paragraph.
                let in_text = !floats || note;
                if (*waiting && in_text) || (floats && note) {
                    found.insert("floating table");
                }
                *waiting = !in_text;
            }
        }
        Open::Story { waiting: true } => {
            found.insert("floating table");
        }
        Open::Section { outside } => {
            let own = std::mem::replace(found, outside);
            found.extend(own.iter().copied());
            if let Some(Open::Paragraph(paragraph)) = open
                .iter_mut()
                .rev()
                .find(|e| matches!(e, Open::Paragraph(_)))
            {
                paragraph.section.extend(own);
            }
        }
        Open::Shape {
            text,
            turned,
            line,
            unwrapped,
        } => {
            if !text && !line {
                found.insert("shape");
            } else if text && turned {
                found.insert("rotated text box");
            }
            if text && unwrapped {
                found.insert("text box without wrapping");
            }
        }
        Open::Vml {
            text,
            picture,
            turned,
            wraps,
            drawn,
            ..
        } => {
            if text && turned {
                found.insert("rotated text box");
            } else if !text && !picture && !drawn {
                found.insert("shape");
                // The translation leaves the shape out, so the text does not go around it.
                if wraps {
                    found.insert("text wrapping");
                }
            }
        }
        Open::Anchor {
            hidden: true,
            before,
            ..
        } => *found = before,
        // A hidden shape in the line shows nothing and the translation keeps its room with no
        // entry; a hidden chart, SmartArt, group or canvas keeps its kinds, as the
        // translation keeps its entry.
        Open::Inline {
            hidden: true,
            drawn: false,
            group: false,
            before,
        } if found.difference(&before).all(|kind| *kind == "shape") => *found = before,
        Open::Anchor {
            wraps,
            drawn,
            outline,
            polygon,
            line,
            ..
        } => {
            // Tight or through without a polygon the layout goes around, the text goes
            // around the frame, which the layout reports; around an object it does not
            // draw, the text does not go at all.
            let around = !line
                && polygon.is_some_and(|polygon| {
                    polygon.start && OUTLINE_POINTS.contains(&polygon.points)
                });
            if (outline && !around) || ((wraps || outline) && !drawn) {
                found.insert("text wrapping");
            }
        }
        Open::Object { preview, drawing } if drawing || !preview => {
            found.insert("embedded object");
        }
        _ => {}
    }
}

/// Whether what comes next is of the text of the body, a header or a footer, in none of its
/// tables and text boxes.
fn in_story_text(open: &[Open]) -> bool {
    open.iter().any(|e| matches!(e, Open::Story { .. }))
        && !open.iter().any(|element| {
            matches!(
                element,
                Open::StoryTable { .. } | Open::Cell | Open::TextBox
            )
        })
}

/// Whether a floating table of the story being read, if it is one with such tables, waits
/// for its paragraph.
fn waiting(open: &mut [Open]) -> Option<&mut bool> {
    open.iter_mut().find_map(|element| match element {
        Open::Story { waiting } => Some(waiting),
        _ => None,
    })
}

/// Whether the innermost run being read is hidden.
fn in_hidden_run(open: &[Open], hiding: &Hiding) -> bool {
    open.iter()
        .rev()
        .find_map(|element| match element {
            Open::Run(run) => Some(run),
            _ => None,
        })
        .is_some_and(|run| hiding.hides(run.paragraph, run.hides))
}

/// Marks the innermost paragraph being read, if any, as one that shows something.
fn shown(open: &mut [Open]) {
    if let Some(Open::Paragraph(paragraph)) = open
        .iter_mut()
        .rev()
        .find(|e| matches!(e, Open::Paragraph(_)))
    {
        paragraph.shown = true;
    }
}

/// Marks the DrawingML object being read, floating or in the line, if any, as one the
/// layout draws.
fn drawn(open: &mut [Open]) {
    if let Some(Open::Anchor { drawn, .. } | Open::Inline { drawn, .. }) = open
        .iter_mut()
        .rev()
        .find(|e| matches!(e, Open::Anchor { .. } | Open::Inline { .. }))
    {
        *drawn = true;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// A ZIP archive of `files`, stored without compression.
    pub(crate) fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let offset = out.len() as u32;
            let (crc, size, length) = (crc32(data), data.len() as u32, name.len() as u16);
            let header = |signature: u32, central: bool| {
                let mut h = signature.to_le_bytes().to_vec();
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend(20u16.to_le_bytes());
                h.extend([0u8; 6]); // flags, method (stored), time
                h.extend(0x21u16.to_le_bytes()); // date
                h.extend(crc.to_le_bytes());
                h.extend(size.to_le_bytes());
                h.extend(size.to_le_bytes());
                h.extend(length.to_le_bytes());
                h.extend(0u16.to_le_bytes());
                if central {
                    h.extend([0u8; 6]); // comment, disk, internal attributes
                    h.extend(0u32.to_le_bytes());
                    h.extend(offset.to_le_bytes());
                }
                h.extend(name.as_bytes());
                h
            };
            out.extend(header(0x0403_4b50, false));
            out.extend(*data);
            central.extend(header(0x0201_4b50, true));
        }
        let (start, count) = (out.len() as u32, files.len() as u16);
        let size = central.len() as u32;
        out.extend(central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(count.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    const NAMESPACES: &str = concat!(
        r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
        r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
        r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
        r#"xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" "#,
        r#"xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" "#,
        r#"xmlns:wpc="http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas" "#,
        r#"xmlns:v="urn:schemas-microsoft-com:vml" "#,
        r#"xmlns:w10="urn:schemas-microsoft-com:office:word" "#,
        r#"xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" "#,
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
        r#"xmlns:o="urn:schemas-microsoft-com:office:office" "#,
        r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#,
    );

    /// A Word document whose body is `body`, with three headers (header1 to header3.xml,
    /// relationships rId3 to rId5) holding `headers`, settings `settings`, a styles part
    /// `styles` and pictures rId1 (GIF), rId2 (PNG), and rId8 to rId11 (EMF and WMF, each by
    /// its two content types). The body's sections name the headers they show.
    fn package(body: &str, headers: [&str; 3], settings: &str, styles: &str) -> Vec<u8> {
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        package_with(
            body,
            headers,
            settings,
            styles,
            [&format!("{rel}/settings"), &format!("{rel}/styles")],
        )
    }

    /// As [`package`], the settings and styles parts named by relationships of types
    /// `types`.
    fn package_with(
        body: &str,
        headers: [&str; 3],
        settings: &str,
        styles: &str,
        types: [&str; 2],
    ) -> Vec<u8> {
        let [settings_type, styles_type] = types;
        let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
        let types = format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Default Extension="emf" ContentType="image/x-emf"/>
<Default Extension="gif" ContentType="image/gif"/>
<Default Extension="png" ContentType="image/png"/>
<Default Extension="wmf" ContentType="image/x-wmf"/>
<Override PartName="/word/media/image4.emf" ContentType="image/emf"/>
<Override PartName="/word/media/image6.wmf" ContentType="image/wmf"/>
<Override PartName="/word/document.xml" ContentType="{main}.document.main+xml"/>
<Override PartName="/word/header1.xml" ContentType="{main}.header+xml"/>
<Override PartName="/word/header2.xml" ContentType="{main}.header+xml"/>
<Override PartName="/word/header3.xml" ContentType="{main}.header+xml"/>
<Override PartName="/word/settings.xml" ContentType="{main}.settings+xml"/>
<Override PartName="/word/styles.xml" ContentType="{main}.styles+xml"/></Types>"#
        );
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let document_rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/image" Target="media/image1.gif"/><Relationship Id="rId2" Type="{rel}/image" Target="media/image2.png"/><Relationship Id="rId3" Type="{rel}/header" Target="header1.xml"/><Relationship Id="rId4" Type="{rel}/header" Target="header2.xml"/><Relationship Id="rId5" Type="{rel}/header" Target="header3.xml"/><Relationship Id="rId6" Type="{settings_type}" Target="settings.xml"/><Relationship Id="rId7" Type="{styles_type}" Target="styles.xml"/><Relationship Id="rId8" Type="{rel}/image" Target="media/image3.emf"/><Relationship Id="rId9" Type="{rel}/image" Target="media/image4.emf"/><Relationship Id="rId10" Type="{rel}/image" Target="media/image5.wmf"/><Relationship Id="rId11" Type="{rel}/image" Target="media/image6.wmf"/></Relationships>"#
        );
        let story = |root: &str, content: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:{root} {NAMESPACES}>{content}</w:{root}>"#
            )
        };
        let body = story("document", &format!("<w:body>{body}</w:body>"));
        let [one, two, three] = headers.map(|content| story("hdr", content));
        let settings = story("settings", settings);
        let styles = story("styles", styles);
        zip(&[
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", rels.as_bytes()),
            ("word/document.xml", body.as_bytes()),
            ("word/_rels/document.xml.rels", document_rels.as_bytes()),
            ("word/header1.xml", one.as_bytes()),
            ("word/header2.xml", two.as_bytes()),
            ("word/header3.xml", three.as_bytes()),
            ("word/settings.xml", settings.as_bytes()),
            ("word/styles.xml", styles.as_bytes()),
            ("word/media/image1.gif", b"GIF"),
            ("word/media/image2.png", b"PNG"),
            ("word/media/image3.emf", b"EMF"),
            ("word/media/image4.emf", b"EMF"),
            ("word/media/image5.wmf", b"WMF"),
            ("word/media/image6.wmf", b"WMF"),
        ])
    }

    /// A document whose body is `body`, its section showing header1.xml, which holds
    /// `header`.
    fn document(body: &str, header: &str, styles: &str) -> Vec<u8> {
        let body = format!(
            r#"{body}<w:sectPr><w:headerReference w:type="default" r:id="rId3"/></w:sectPr>"#
        );
        package(&body, [header, "", ""], "", styles)
    }

    fn kinds(body: &str) -> Vec<String> {
        scan_bytes(document(body, "", "")).unwrap().kinds
    }

    /// The bookmarks are those of every part, whatever its content type, since the library
    /// finds a header by its relationship. A part that cannot be read leaves them unknown and
    /// the kinds of content as they are.
    #[test]
    fn the_bookmarks_of_every_part_are_found() {
        let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
        let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        let scanned = |kind: &str, part: &str| {
            let kind = match kind {
                "" => String::new(),
                kind => {
                    format!(r#"<Override PartName="/word/other.xml" ContentType="{kind}"/>"#)
                }
            };
            let types = format!(
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{main}.document.main+xml"/>{kind}</Types>"#
            );
            let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
            let body = format!(
                r#"<w:document {w}><w:body><w:p><w:bookmarkStart w:id="0" w:name="Body"/></w:p><w:sectPr><w:lnNumType w:countBy="1"/></w:sectPr></w:body></w:document>"#
            );
            scan_bytes(zip(&[
                ("[Content_Types].xml", types.as_bytes()),
                ("_rels/.rels", rels.as_bytes()),
                ("word/document.xml", body.as_bytes()),
                ("word/other.xml", part.as_bytes()),
            ]))
            .unwrap()
        };
        let header =
            format!(r#"<w:hdr {w}><w:p><w:bookmarkStart w:id="1" w:name="Head"/></w:p></w:hdr>"#);
        let names = |names: &[&str]| Some(names.iter().map(|name| (*name).to_owned()).collect());
        for kind in [
            &format!("{main}.header+xml"),
            &format!(
                "{}.header+xml",
                main.replace("wordprocessingml", "WordprocessingML")
            ),
            "application/xml",
            "text/XML",
            "",
        ] {
            assert_eq!(
                scanned(kind, &header).bookmarks,
                names(&["Body", "Head"]),
                "{kind}"
            );
        }
        assert_eq!(
            scanned("image/png", "\u{89}PNG").bookmarks,
            names(&["Body"])
        );
        let cut_off = scanned(&format!("{main}.comments+xml"), "<w:comments");
        assert_eq!(cut_off.bookmarks, None);
        assert_eq!(cut_off.kinds, ["line numbers"]);
    }

    fn graphic(uri: &str, content: &str) -> String {
        format!(
            r#"<w:p><w:r><w:drawing><wp:inline><a:graphic><a:graphicData uri="{uri}">{content}</a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        )
    }

    fn anchored(wrap: &str) -> String {
        format!(
            r#"<w:p><w:r><w:drawing><wp:anchor>{wrap}<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><a:blip r:embed="rId2"/></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#
        )
    }

    fn anchored_text_box(wrap: &str) -> String {
        format!(
            r#"<w:p><w:r><w:drawing><wp:anchor>{wrap}<a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp>{TEXT}</wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#
        )
    }

    fn shape(content: &str) -> String {
        graphic(
            "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
            &format!("<wps:wsp>{content}</wps:wsp>"),
        )
    }

    const TEXT: &str = "<wps:txbx><w:txbxContent><w:p/></w:txbxContent></wps:txbx>";

    fn section(content: &str) -> String {
        format!("<w:p/><w:sectPr>{content}</w:sectPr>")
    }

    /// The start of a section where the one before ends.
    const CONTINUOUS: &str = r#"<w:type w:val="continuous"/>"#;

    /// A paragraph that ends a section with the properties `content`, with a run of `run`.
    fn ending_section(content: &str, run: &str) -> String {
        format!("<w:p><w:pPr><w:sectPr>{content}</w:sectPr></w:pPr><w:r>{run}</w:r></w:p>")
    }

    fn pict(content: &str) -> String {
        format!("<w:p><w:r><w:pict>{content}</w:pict></w:r></w:p>")
    }

    /// A `wp:wrapTight` or `wp:wrapThrough` (`wrap`) with a polygon of `points` points.
    fn polygon(wrap: &str, points: usize) -> String {
        let mut corners = String::from(r#"<wp:start x="0" y="0"/><wp:lineTo x="0" y="21600"/>"#);
        for n in 2..points {
            corners.push_str(&format!(r#"<wp:lineTo x="{}" y="0"/>"#, n * 10));
        }
        format!(
            r#"<wp:{wrap} wrapText="bothSides"><wp:wrapPolygon>{corners}</wp:wrapPolygon></wp:{wrap}>"#
        )
    }

    /// A floating VML picture wrapped `wrap` (`tight` or `through`) with `wrapcoords`.
    fn wrapcoords(wrap: &str, list: &str) -> String {
        format!(
            r#"<v:shape style="position:absolute" wrapcoords="{list}"><v:imagedata r:id="rId2"/><w10:wrap type="{wrap}"/></v:shape>"#
        )
    }

    /// Each kind, from the smallest markup that holds it.
    #[test]
    fn every_kind_is_found() {
        let cases: Vec<(String, &str)> = vec![
            (graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", ""), "chart"),
            (
                graphic("http://schemas.microsoft.com/office/drawing/2014/chartex", ""),
                "chart",
            ),
            (
                graphic("http://schemas.openxmlformats.org/drawingml/2006/diagram", ""),
                "SmartArt",
            ),
            (shape("<wps:spPr/>"), "shape"),
            (
                graphic(
                    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
                    "<wpg:wgp/>",
                ),
                "shape",
            ),
            (pict(r#"<v:rect style="width:10pt"/>"#), "shape"),
            (pict(r#"<v:oval style="width:10pt"/>"#), "shape"),
            (shape(r#"<wps:spPr><a:prstGeom prst="rect"/></wps:spPr>"#), "shape"),
            (pict("<v:group><v:shape/></v:group>"), "shape"),
            ("<w:p><w:r><w:object/></w:r></w:p>".to_owned(), "embedded object"),
            (
                "<w:p><w:r><w:object><w:drawing/></w:object></w:r></w:p>".to_owned(),
                "embedded object",
            ),
            ("<w:p><m:oMathPara><m:oMath/></m:oMathPara></w:p>".to_owned(), "equation"),
            (
                graphic(
                    "http://schemas.openxmlformats.org/drawingml/2006/picture",
                    r#"<a:blip r:embed="rId1"/>"#,
                ),
                "picture format",
            ),
            (
                pict(r#"<v:shape><v:imagedata r:id="rId1"/></v:shape>"#),
                "picture format",
            ),
            // A continuous section after columns, equal or of their own widths, in columns,
            // after columns whose text goes on after a break, and one with a break of its own.
            (
                section(r#"<w:cols w:num="2"/>"#) + &section(CONTINUOUS),
                "continuous section in columns",
            ),
            (
                section(r#"<w:cols w:equalWidth="0"><w:col w:w="10"/><w:col w:w="10"/></w:cols>"#)
                    + &section(CONTINUOUS),
                "continuous section in columns",
            ),
            (
                section("") + &section(&format!(r#"{CONTINUOUS}<w:cols w:num="3"/>"#)),
                "continuous section in columns",
            ),
            (
                ending_section(r#"<w:cols w:num="2"/>"#, r#"<w:br w:type="page"/><w:t>A</w:t>"#)
                    + &section(CONTINUOUS),
                "continuous section in columns",
            ),
            (
                ending_section(r#"<w:cols w:num="2"/>"#, "")
                    + r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#
                    + &section(CONTINUOUS),
                "continuous section in columns",
            ),
            (section(r#"<w:docGrid w:type="lines" w:linePitch="360"/>"#), "document grid"),
            (section(r#"<w:lnNumType w:countBy="1"/>"#), "line numbers"),
            (
                section(r#"<w:pgBorders><w:top w:val="single"/></w:pgBorders>"#),
                "page borders",
            ),
            (section(r#"<w:vAlign w:val="center"/>"#), "vertical alignment"),
            (r#"<w:p><w:pPr><w:framePr w:dropCap="drop"/></w:pPr></w:p>"#.to_owned(), "text frame"),
            (
                r#"<w:tbl><w:tblPr><w:tblpPr w:tblpY="10"/></w:tblPr></w:tbl>"#.to_owned(),
                "floating table",
            ),
            (anchored("<wp:wrapTight/>"), "text wrapping"),
            (anchored("<wp:wrapThrough/>"), "text wrapping"),
            (pict(r#"<v:rect><v:textbox/><w10:wrap type="tight"/></v:rect>"#), "text wrapping"),
            // Tight or through around a polygon the layout does not go around: none, fewer
            // than 3 points, a coordinate that is not a whole number, a polygon without its
            // start, more points than the layout's bound; and the wrapping of a later wrap
            // element, which decides.
            (anchored(r#"<wp:wrapThrough wrapText="bothSides"><wp:wrapPolygon/></wp:wrapThrough>"#), "text wrapping"),
            (anchored(&polygon("wrapTight", 2)), "text wrapping"),
            (
                anchored(&polygon("wrapTight", 3).replace(r#"x="0" y="21600""#, r#"x="0.5" y="21600""#)),
                "text wrapping",
            ),
            (anchored(&polygon("wrapTight", 3).replace("wp:start", "wp:lineTo")), "text wrapping"),
            (anchored(&polygon("wrapThrough", 1025)), "text wrapping"),
            (anchored(&format!("{}<wp:wrapTight/>", polygon("wrapTight", 3))), "text wrapping"),
            // Schema-invalid markup the reader takes in part: a second start is left out,
            // so that 3 elements are 2 points; a second polygon is left out.
            (
                anchored(&polygon("wrapTight", 3).replace(
                    r#"<wp:lineTo x="0" y="21600"/>"#,
                    r#"<wp:start x="0" y="21600"/>"#,
                )),
                "text wrapping",
            ),
            (
                anchored(&polygon("wrapTight", 2).replace(
                    "</wp:wrapPolygon>",
                    r#"</wp:wrapPolygon><wp:wrapPolygon><wp:start x="0" y="0"/><wp:lineTo x="0" y="1"/><wp:lineTo x="1" y="0"/></wp:wrapPolygon>"#,
                )),
                "text wrapping",
            ),
            (pict(&wrapcoords("tight", "0 0 0 21600 21600 0 0")), "text wrapping"),
            (pict(&wrapcoords("tight", "0 0 0 21600")), "text wrapping"),
            (pict(&wrapcoords("through", "0 0 0 21600 21600 x")), "text wrapping"),
            (pict(&wrapcoords("through", &vec!["0 0"; 1025].join(" "))), "text wrapping"),
            // A line goes around its frame whatever its polygon.
            (
                format!(
                    r#"<w:p><w:r><w:drawing><wp:anchor>{}<a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:spPr><a:prstGeom prst="line"/></wps:spPr></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#,
                    polygon("wrapTight", 3)
                ),
                "text wrapping",
            ),
            (
                pict(r#"<v:line style="position:absolute" from="0,0" to="10pt,0" wrapcoords="0 0 0 21600 21600 0 0 0"><w10:wrap type="tight"/></v:line>"#),
                "text wrapping",
            ),
            (
                format!("<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>", anchored("<wp:wrapSquare/>")),
                "text wrapping",
            ),
            (
                r#"<w:tbl><w:tr><w:tc><w:tcPr><w:textDirection w:val="btLr"/></w:tcPr></w:tc></w:tr></w:tbl>"#
                    .to_owned(),
                "vertical text",
            ),
            (shape(&format!(r#"<wps:bodyPr vert="vert270"/>{TEXT}"#)), "vertical text"),
            (
                pict(r#"<v:rect><v:textbox style="layout-flow:vertical"/></v:rect>"#),
                "vertical text",
            ),
            (
                shape(&format!(r#"<wps:spPr><a:xfrm rot="5400000"/></wps:spPr>{TEXT}"#)),
                "rotated text box",
            ),
            (
                pict(r#"<v:rect style="rotation:90"><v:textbox/></v:rect>"#),
                "rotated text box",
            ),
            (shape(r#"<wps:linkedTxbx id="1" seq="1"/>"#), "linked text box"),
            (
                pict(
                    r##"<v:rect id="t1" o:spid="s1"><v:textbox style="mso-next-textbox:#t2"/></v:rect>"##,
                ),
                "linked text box",
            ),
            (
                shape(&format!(r#"{TEXT}<wps:bodyPr vert="horz" wrap="none"/>"#)),
                "text box without wrapping",
            ),
            (
                pict(r#"<v:rect style="mso-wrap-style:none"><v:textbox/></v:rect>"#),
                "text box without wrapping",
            ),
            (
                pict(
                    r#"<v:rect style="mso-wrap-style:tight"><v:textbox style="mso-wrap-style:none"/></v:rect>"#,
                ),
                "text box without wrapping",
            ),
            // Vertical text that does not wrap is drawn across and wraps, which its own entry
            // says.
            (
                shape(&format!(r#"{TEXT}<wps:bodyPr vert="vert270" wrap="none"/>"#)),
                "vertical text",
            ),
            (
                pict(
                    r#"<v:rect style="mso-wrap-style:none"><v:textbox style="layout-flow:vertical"/></v:rect>"#,
                ),
                "vertical text",
            ),
            (
                shape("<wps:txbx><w:txbxContent><w:tbl/></w:txbxContent></wps:txbx>"),
                "text box content",
            ),
            (
                shape(&format!(
                    "<wps:txbx><w:txbxContent>{}</w:txbxContent></wps:txbx>",
                    anchored("")
                )),
                "text box content",
            ),
            (r#"<w:p><w:pPr><w:bidi/></w:pPr></w:p>"#.to_owned(), "right-to-left text"),
            (
                "<w:tbl><w:tblPr><w:bidiVisual/></w:tblPr></w:tbl>".to_owned(),
                "right-to-left text",
            ),
            (
                r#"<w:p><w:r><w:rPr><w:rtl w:val="1"/></w:rPr></w:r></w:p>"#.to_owned(),
                "right-to-left text",
            ),
            (r#"<w:p><w:r><w:ruby/></w:r></w:p>"#.to_owned(), "ruby"),
            (
                r#"<w:p><w:r><w:rPr><w:fitText w:val="720"/></w:rPr></w:r></w:p>"#.to_owned(),
                "text fitting",
            ),
            (
                r#"<w:tbl><w:tr><w:tc><w:tcPr><w:tcFitText/></w:tcPr></w:tc></w:tr></w:tbl>"#
                    .to_owned(),
                "text fitting",
            ),
        ];
        let mut seen = BTreeSet::new();
        for (body, kind) in &cases {
            assert_eq!(kinds(body), [*kind], "{body}");
            seen.insert(*kind);
        }
        let all: BTreeSet<&str> = KINDS.iter().map(|(name, _)| *name).collect();
        assert_eq!(seen, all, "every kind has a case");
    }

    /// The layout lays endnotes and their separator out as text of the body, which goes
    /// around their floating objects, but not around those of footnotes, nor of the
    /// continuation separator and notice of endnotes.
    #[test]
    fn text_wraps_around_the_objects_of_endnotes_as_around_the_body_s() {
        let main = "application/vnd.openxmlformats-officedocument.wordprocessingml";
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let typed = |notes: &str, attributes: &str, content: &str| {
            let types = format!(
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{main}.document.main+xml"/><Override PartName="/word/notes.xml" ContentType="{main}.{notes}+xml"/></Types>"#
            );
            let rels = format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="word/document.xml"/></Relationships>"#
            );
            let body = format!("<w:document {NAMESPACES}><w:body><w:p/></w:body></w:document>");
            let note = notes.trim_end_matches('s');
            let part = format!(
                r#"<w:{notes} {NAMESPACES}><w:{note} {attributes} w:id="1">{content}</w:{note}></w:{notes}>"#
            );
            scan_bytes(zip(&[
                ("[Content_Types].xml", types.as_bytes()),
                ("_rels/.rels", rels.as_bytes()),
                ("word/document.xml", body.as_bytes()),
                ("word/notes.xml", part.as_bytes()),
            ]))
            .unwrap()
            .kinds
        };
        let kinds = |notes: &str, content: &str| typed(notes, "", content);
        let vml = pict(r#"<v:rect><v:textbox/><w10:wrap type="square"/></v:rect>"#);
        for content in [anchored("<wp:wrapSquare/>"), vml] {
            assert_eq!(kinds("endnotes", &content), Vec::<String>::new());
            assert_eq!(kinds("footnotes", &content), ["text wrapping"]);
            let cell = format!("<w:tbl><w:tr><w:tc>{content}</w:tc></w:tr></w:tbl>");
            assert_eq!(kinds("endnotes", &cell), ["text wrapping"]);
            for (kind, found) in [
                ("normal", false),
                ("separator", false),
                ("continuationSeparator", true),
                ("continuationNotice", true),
            ] {
                let attributes = format!(r#"w:type="{kind}""#);
                assert_eq!(
                    typed("endnotes", &attributes, &content).contains(&"text wrapping".to_owned()),
                    found,
                    "{kind}"
                );
            }
        }
        // A table of a note does not float: Word ignores its position, so there is nothing
        // to report, with a paragraph after it or none, in the text or in a cell.
        let floating = r#"<w:tbl><w:tblPr><w:tblpPr w:tblpY="10"/></w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#;
        let cell = format!("<w:tbl><w:tr><w:tc>{floating}<w:p/></w:tc></w:tr></w:tbl>");
        for notes in ["footnotes", "endnotes"] {
            for content in [
                format!("{floating}<w:p/>"),
                format!("<w:p/>{floating}"),
                cell.clone(),
            ] {
                assert_eq!(
                    kinds(notes, &content),
                    Vec::<String>::new(),
                    "{notes} {content}"
                );
            }
        }
        assert_eq!(
            kinds("endnotes", &anchored("<wp:wrapTight/>")),
            ["text wrapping"]
        );
    }

    /// What the layout lays out, or leaves out as Word does, is no such content.
    #[test]
    fn what_the_layout_lays_out_is_not_found() {
        let cases: Vec<String> = vec![
            // A picture in PNG, inline and anchored without wrapping; a basic text box.
            graphic(
                "http://schemas.openxmlformats.org/drawingml/2006/picture",
                r#"<a:blip r:embed="rId2"/>"#,
            ),
            anchored("<wp:wrapNone/>"),
            // Text wrapped square or top and bottom around a picture or a text box of the
            // body.
            anchored("<wp:wrapSquare/>"),
            anchored("<wp:wrapTopAndBottom/>"),
            anchored_text_box("<wp:wrapSquare/>"),
            pict(r#"<v:rect><v:textbox/><w10:wrap type="square"/></v:rect>"#),
            pict(r#"<v:shape><v:imagedata r:id="rId2"/><w10:wrap type="topAndBottom"/></v:shape>"#),
            // Tight or through, around a wrapping polygon of 3 to 1024 points, in commas too.
            anchored(r#"<wp:wrapTight wrapText="bothSides"><wp:wrapPolygon edited="0"><wp:start x="0" y="0"/><wp:lineTo x="0" y="21600"/><wp:lineTo x="21600" y="0"/><wp:lineTo x="0" y="0"/></wp:wrapPolygon></wp:wrapTight>"#),
            anchored(&polygon("wrapThrough", 3)),
            anchored(&polygon("wrapThrough", 1024)),
            pict(r#"<v:shape wrapcoords="0 0 0 21600 21600 0 0 0"><v:imagedata r:id="rId2"/><w10:wrap type="tight"/></v:shape>"#),
            pict(r#"<v:rect wrapcoords="0 0 0 21600 21600 0 0 0"><v:textbox/><w10:wrap type="through"/></v:rect>"#),
            pict(&wrapcoords("through", "0,0,0,21600,21600,0")),
            pict(&wrapcoords("tight", &vec!["0 0"; 1024].join(" "))),
            shape(TEXT),
            shape(&format!(r#"<wps:bodyPr vert="horz"/><wps:spPr><a:xfrm rot="0"/></wps:spPr>{TEXT}"#)),
            pict(r#"<v:rect style="rotation:0"><v:textbox style="layout-flow:horizontal"/></v:rect>"#),
            // Text that wraps, as the shape's style says before that of its v:textbox, and a
            // line, which has no text.
            shape(&format!(r#"{TEXT}<wps:bodyPr wrap="square"/>"#)),
            pict(
                r#"<v:rect style="mso-wrap-style:square"><v:textbox style="mso-wrap-style:none"/></v:rect>"#,
            ),
            shape(
                r#"<wps:spPr><a:prstGeom prst="line"/></wps:spPr><wps:bodyPr wrap="none"/>"#,
            ),
            pict(r#"<v:shape><v:imagedata r:id="rId2"/></v:shape>"#),
            pict(r#"<v:shape><v:imagedata r:id="rId8"/></v:shape>"#),
            pict(r#"<v:shape><v:imagedata r:id="rId9"/></v:shape>"#),
            pict(r#"<v:shape><v:imagedata r:id="rId10"/></v:shape>"#),
            pict(r#"<v:shape><v:imagedata r:id="rId11"/></v:shape>"#),
            // A turned picture is not a turned text box; wrapping in front of the text.
            pict(r#"<v:shape style="rotation:90"><v:imagedata r:id="rId2"/><w10:wrap type="none"/></v:shape>"#),
            // An embedded object shown by its preview picture; a shape type defines only.
            r#"<w:p><w:r><w:object><v:shapetype/><v:shape><v:imagedata r:id="rId2"/></v:shape></w:object></w:r></w:p>"#.to_owned(),
            pict("<v:shapetype><v:path/></v:shapetype>"),
            // A box that names itself as its next one, by its id or its o:spid.
            pict(r##"<v:rect id="t1"><v:textbox style="mso-next-textbox:#t1"/></v:rect>"##),
            pict(
                r##"<v:rect o:spid="_x0000_s2050"><v:textbox style="mso-next-textbox:#_x0000_s2050"/></v:rect>"##,
            ),
            pict(r##"<v:rect><v:textbox style="mso-next-textbox:"/></v:rect>"##),
            // Lines of DrawingML and VML, with text wrapped around them, and horizontal rules.
            shape(r#"<wps:spPr><a:prstGeom prst="line"/></wps:spPr>"#),
            shape(r#"<wps:spPr><a:prstGeom prst="straightConnector1"/></wps:spPr>"#),
            r#"<w:p><w:r><w:drawing><wp:anchor><wp:wrapSquare/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:spPr><a:prstGeom prst="line"/></wps:spPr></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#.to_owned(),
            pict(r#"<v:line from="0,0" to="10pt,0"><w10:wrap type="topAndBottom"/></v:line>"#),
            pict(r#"<v:rect style="width:0;height:1.5pt" o:hr="t"/>"#),
            // A turned line is no turned text box (from the review of #668): the
            // translation reports its turn, which no kind of content names.
            shape(r#"<wps:spPr><a:xfrm rot="5400000"/><a:prstGeom prst="line"/></wps:spPr>"#),
            // One column, the default grid and line numbering off, page borders of none.
            section(r#"<w:cols w:num="1" w:space="720"/><w:docGrid w:type="default"/><w:lnNumType w:countBy="0"/><w:pgBorders><w:top w:val="none"/><w:left w:val="nil"/></w:pgBorders><w:vAlign w:val="top"/>"#),
            section(r#"<w:cols><w:col w:w="10"/></w:cols>"#),
            // Text in columns, which the layout lays out: one section, a second that starts a
            // page or the next column, and a continuous one after a page or column break.
            section(r#"<w:cols w:num="2"/>"#),
            section(r#"<w:cols w:num="2"/>"#) + &section(r#"<w:cols w:num="2"/>"#),
            section(r#"<w:cols w:num="2"/>"#)
                + &section(r#"<w:type w:val="nextColumn"/><w:cols w:num="2"/>"#),
            ending_section(r#"<w:cols w:num="2"/>"#, r#"<w:t>A</w:t><w:br w:type="page"/>"#)
                + &section(CONTINUOUS),
            ending_section(r#"<w:cols w:num="2"/>"#, r#"<w:br w:type="column"/>"#)
                + &section(CONTINUOUS),
            // Continuous sections of one column: widths without w:equalWidth off, one width
            // where w:num says two, two where it says one, and no number.
            section(r#"<w:cols><w:col w:w="10"/><w:col w:w="10"/></w:cols>"#)
                + &section(CONTINUOUS),
            section(r#"<w:cols w:num="2" w:equalWidth="0"><w:col w:w="10"/></w:cols>"#)
                + &section(CONTINUOUS),
            section(r#"<w:cols w:num="1" w:equalWidth="0"><w:col w:w="10"/><w:col w:w="10"/></w:cols>"#)
                + &section(CONTINUOUS),
            section(r#"<w:cols w:num="0"/>"#) + &section(CONTINUOUS),
            // Line numbers without w:countBy, which the translation does not report either,
            // a section's right-to-left page setup, and borders of paragraphs and tables.
            section(r#"<w:lnNumType w:restart="newPage"/><w:bidi/>"#),
            r#"<w:p><w:pPr><w:pBdr><w:top w:val="single"/></w:pBdr></w:pPr></w:p>"#.to_owned(),
            r#"<w:tbl><w:tblPr><w:tblBorders><w:top w:val="single"/><w:left w:val="single"/></w:tblBorders></w:tblPr></w:tbl>"#.to_owned(),
            r#"<w:tbl><w:tr><w:tc><w:tcPr><w:textDirection w:val="lrTbV"/></w:tcPr></w:tc></w:tr></w:tbl>"#.to_owned(),
            // A cell's vertical alignment; text from left to right.
            r#"<w:tbl><w:tr><w:tc><w:tcPr><w:vAlign w:val="center"/><w:textDirection w:val="lrTb"/><w:tcFitText w:val="0"/></w:tcPr></w:tc></w:tr></w:tbl>"#.to_owned(),
            r#"<w:p><w:pPr><w:bidi w:val="0"/></w:pPr><w:r><w:rPr><w:rtl w:val="false"/></w:rPr></w:r></w:p>"#.to_owned(),
            // Deleted content, the formatting a revision replaced, a fallback.
            format!("<w:p><w:del>{}</w:del></w:p>", "<w:r><w:object/></w:r>"),
            r#"<w:p><w:pPr><w:pPrChange><w:pPr><w:framePr w:w="10"/></w:pPr></w:pPrChange></w:pPr></w:p>"#.to_owned(),
            section(r#"<w:sectPrChange><w:sectPr><w:cols w:num="2"/></w:sectPr></w:sectPrChange>"#),
            format!(
                "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></w:r></w:p>",
                "<w:drawing/>",
                "<w:pict><v:rect/></w:pict>"
            ),
        ];
        for body in &cases {
            assert_eq!(kinds(body), Vec::<String>::new(), "{body}");
        }
    }

    /// The stories are read, headers too, and the styles are not.
    #[test]
    fn headers_are_read_and_styles_are_not() {
        let chart = graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", "");
        assert_eq!(
            scan_bytes(document("<w:p/>", &chart, "")).unwrap().kinds,
            ["chart"]
        );
        let framed = r#"<w:style w:styleId="Frame"><w:pPr><w:framePr w:w="10"/></w:pPr></w:style>"#;
        assert!(
            scan_bytes(document("<w:p/>", "", framed))
                .unwrap()
                .kinds
                .is_empty()
        );
        // Kinds come in the order of KINDS, each once.
        let numbered = section(r#"<w:lnNumType w:countBy="1"/>"#);
        assert_eq!(
            kinds(&format!("{numbered}{chart}{chart}")),
            ["chart", "line numbers"]
        );
    }

    #[test]
    fn floating_tables_are_found_where_no_paragraph_comes_after_them() {
        // The layout puts a floating table of the body or a header at its place when it has a
        // paragraph after it to be anchored to, past other floating tables only, and reports
        // the others.
        let table = |position: &str, cell: &str| {
            format!("<w:tbl><w:tblPr>{position}</w:tblPr><w:tr><w:tc>{cell}</w:tc></w:tr></w:tbl>")
        };
        let floating = table(r#"<w:tblpPr w:tblpY="10"/>"#, "<w:p/>");
        let still = table("", "<w:p/>");
        let within =
            |content: &str| format!("<w:sdt><w:sdtContent>{content}</w:sdtContent></w:sdt>");
        let hidden = "<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr></w:p>";
        let in_header = |header: &str| scan_bytes(document("<w:p/>", header, "")).unwrap().kinds;
        for text in [
            format!("{floating}<w:p/>"),
            format!("{floating}{floating}<w:p/>{still}<w:p/>"),
            format!("{}<w:p/>", within(&floating)),
            format!("{floating}{}", within("<w:p/>")),
            format!("{floating}{hidden}<w:p/>"),
            format!("{still}{still}"),
        ] {
            assert!(in_header(&text).is_empty(), "{text}");
            assert!(kinds(&text).is_empty(), "{text}");
        }
        for text in [
            floating.clone(),
            format!("<w:p/>{floating}"),
            format!("{floating}{still}<w:p/>"),
            format!("{floating}<w:p/>{floating}"),
            // A hidden paragraph shows nothing, and the translation leaves it out.
            format!("{floating}{hidden}"),
            // In a table cell, though a paragraph comes after both tables.
            format!("{}<w:p/>", table("", &format!("{floating}<w:p/>"))),
        ] {
            assert_eq!(in_header(&text), ["floating table"], "{text}");
            assert_eq!(kinds(&text), ["floating table"], "{text}");
        }
        // With the reference of a footnote it stays in the text, in a nested table too, and
        // so does a table before it, which it parts from the paragraph. Not with one in a
        // hidden run, which the translation leaves out.
        let reference = |props: &str| {
            format!(r#"<w:p><w:r>{props}<w:footnoteReference w:id="1"/></w:r></w:p>"#)
        };
        let noted = |cell: &str| table(r#"<w:tblpPr w:tblpY="10"/>"#, cell);
        let shown = noted(&reference(""));
        for text in [
            format!("{shown}<w:p/>"),
            format!("{}<w:p/>", noted(&table("", &reference("")))),
            format!("{floating}{}<w:p/>", table("", &reference(""))),
        ] {
            assert_eq!(kinds(&text), ["floating table"], "{text}");
        }
        let hidden = noted(&reference("<w:rPr><w:vanish/></w:rPr>"));
        assert!(kinds(&format!("{hidden}<w:p/>")).is_empty());
        assert!(
            kinds(&format!(
                "{floating}<w:p/>{}<w:p/>",
                table("", &reference(""))
            ))
            .is_empty()
        );
    }

    #[test]
    fn a_drawing_marked_hidden_that_shows_nothing_is_not_found() {
        // #592: Word shows nothing of a floating drawing whose wp:docPr is hidden, and the
        // translation leaves it out with no entry: a shape that the text wraps around, a
        // chart, an object in a text box.
        let hidden = |anchor: &str| {
            anchor.replace(
                "<a:graphic>",
                r#"<wp:docPr id="1" name="d" hidden="1"/><a:graphic>"#,
            )
        };
        let chart = r#"<w:p><w:r><w:drawing><wp:anchor><wp:wrapSquare/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#;
        let wsp = r#"<w:p><w:r><w:drawing><wp:anchor><wp:wrapSquare/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp/></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#;
        let tight = anchored("<wp:wrapTight/>");
        let in_box = shape(&format!(
            "<wps:txbx><w:txbxContent>{}</w:txbxContent></wps:txbx>",
            hidden(&anchored("<wp:wrapSquare/>"))
        ));
        assert_eq!(kinds(wsp), ["shape", "text wrapping"]);
        for body in [hidden(chart), hidden(wsp), hidden(&tight), in_box] {
            assert!(kinds(&body).is_empty(), "{body}");
        }
        // What was found before it stays found, and so does what is found after it.
        assert_eq!(
            kinds(&format!("{chart}{}", hidden(wsp))),
            ["chart", "text wrapping"]
        );
        assert_eq!(
            kinds(&format!("{}{wsp}", hidden(chart))),
            ["shape", "text wrapping"]
        );
        // hidden="true" too; hidden="0", hidden on wp:anchor itself, and a drawing in the
        // line, which Word lays out, are found as before.
        assert!(kinds(&hidden(wsp).replace(r#""1""#, r#""true""#)).is_empty());
        assert_eq!(
            kinds(&hidden(wsp).replace(r#"hidden="1""#, r#"hidden="0""#)),
            ["shape", "text wrapping"]
        );
        assert_eq!(
            kinds(&wsp.replace("<wp:anchor>", r#"<wp:anchor hidden="1">"#)),
            ["shape", "text wrapping"]
        );
        // In the line, a hidden shape is not found either (case 04): the translation keeps
        // its room, empty, as Word does; a hidden text box whose box is turned still is,
        // since its text is drawn, and so is a shape that is not hidden.
        let hidden_inline = |drawing: String| {
            drawing.replace(
                "<a:graphic>",
                r#"<wp:docPr id="1" name="d" hidden="1"/><a:graphic>"#,
            )
        };
        assert!(kinds(&hidden_inline(shape(""))).is_empty());
        // From the review of #738: a hidden chart in the line is still found, as the
        // translation still lists it; no reference shows what Word does with it.
        let chart = graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", "");
        assert_eq!(kinds(&hidden_inline(chart)), ["chart"]);
        // A hidden group in the line too (from the re-check of #738): the translation lists
        // it, hidden or not.
        let group = graphic(
            "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
            r#"<wpg:wgp xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"/>"#,
        );
        assert_eq!(kinds(&hidden_inline(group)), ["shape"]);
        assert_eq!(
            kinds(&hidden_inline(shape(&format!(
                r#"<wps:spPr><a:xfrm rot="5400000"/></wps:spPr>{TEXT}"#
            )))),
            ["rotated text box"]
        );
        assert_eq!(kinds(&shape("")), ["shape"]);
        assert_eq!(
            kinds(&format!("{}{}", shape(""), hidden_inline(shape("")))),
            ["shape"]
        );
    }

    /// #675: Word shows no drawing, VML drawing or embedded object of a hidden run, and the
    /// translation leaves them out without an entry (#447), so they are not found.
    #[test]
    fn the_objects_of_hidden_runs_are_not_found() {
        let hide = |body: &str, properties: &str| {
            body.replace("<w:r>", &format!("<w:r><w:rPr>{properties}</w:rPr>"))
        };
        let objects = [
            (graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", ""), "chart"),
            (shape(""), "shape"),
            (pict(r#"<v:rect style="width:10pt"/>"#), "shape"),
            ("<w:p><w:r><w:object/></w:r></w:p>".to_owned(), "embedded object"),
            (
                "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\"><w:object/></mc:Choice></mc:AlternateContent></w:r></w:p>".to_owned(),
                "embedded object",
            ),
        ];
        for (body, kind) in &objects {
            assert_eq!(kinds(body), [*kind], "{body}");
            for on in ["", r#" w:val="1""#, r#" w:val="true""#, r#" w:val="on""#] {
                let hidden = hide(body, &format!("<w:vanish{on}/>"));
                assert!(kinds(&hidden).is_empty(), "{hidden}");
            }
            // Turned off, or not an on/off value, w:vanish hides nothing, and neither do
            // w:specVanish and w:webHidden, nor the formatting a revision replaced.
            for shows in [
                r#"<w:vanish w:val="0"/>"#,
                r#"<w:vanish w:val="false"/>"#,
                r#"<w:vanish w:val="off"/>"#,
                r#"<w:vanish w:val="yes"/>"#,
                "<w:specVanish/>",
                "<w:webHidden/>",
                "<w:rPrChange><w:rPr><w:vanish/></w:rPr></w:rPrChange>",
            ] {
                let body = hide(body, shows);
                assert_eq!(kinds(&body), [*kind], "{body}");
            }
        }
        // A hidden run hides only what it holds; a hidden paragraph mark hides no run.
        let object = "<w:r><w:object/></w:r>";
        let hidden = "<w:r><w:rPr><w:vanish/></w:rPr><w:t>a</w:t></w:r>";
        let mark = "<w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr>";
        assert_eq!(
            kinds(&format!("<w:p>{hidden}{object}</w:p>")),
            ["embedded object"]
        );
        assert_eq!(
            kinds(&format!("<w:p>{mark}{object}</w:p>")),
            ["embedded object"]
        );
        // What else a hidden run holds is found: the translation lists ruby, hidden or not.
        assert_eq!(
            kinds("<w:p><w:r><w:rPr><w:vanish/></w:rPr><w:ruby/></w:r></w:p>"),
            ["ruby"]
        );
        // In a text box, a hidden run of its own hides its objects.
        let in_box = shape(&format!(
            "<wps:txbx><w:txbxContent><w:p>{}</w:p></w:txbxContent></wps:txbx>",
            hide(object, "<w:vanish/>")
        ));
        assert!(kinds(&in_box).is_empty(), "{in_box}");
    }

    /// #765: right-to-left text in a hidden run of a paragraph that shows is not found, as
    /// the layout skips hidden text before it reports right-to-left text; whether the run is
    /// hidden is known only once its properties are read.
    #[test]
    fn right_to_left_text_in_a_hidden_run_is_not_found() {
        let shown = "<w:r><w:t>a</w:t></w:r>";
        let run = |properties: &str| {
            format!("<w:p>{shown}<w:r><w:rPr>{properties}</w:rPr><w:t>b</w:t></w:r></w:p>")
        };
        for properties in [
            "<w:vanish/><w:rtl/>",
            "<w:rtl/><w:vanish/>",
            r#"<w:rtl w:val="0"/>"#,
        ] {
            let body = run(properties);
            assert!(kinds(&body).is_empty(), "{body}");
        }
        for properties in ["<w:rtl/>", r#"<w:vanish w:val="0"/><w:rtl/>"#] {
            let body = run(properties);
            assert_eq!(kinds(&body), ["right-to-left text"], "{body}");
        }
        // #777: the layout reports a paragraph mark's w:rtl only for the text of a list label
        // or of a simple field without a result; the paragraph's direction and its runs' count
        // beside it.
        let mark = |properties: &str, run: &str| {
            format!("<w:p><w:pPr>{properties}<w:rPr><w:rtl/></w:rPr></w:pPr>{shown}{run}</w:p>")
        };
        let numbered = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#;
        for body in [mark("", ""), mark(numbered, "")] {
            assert!(kinds(&body).is_empty(), "{body}");
        }
        let turned = "<w:r><w:rPr><w:rtl/></w:rPr><w:t>b</w:t></w:r>";
        for body in [mark("<w:bidi/>", ""), mark("", turned)] {
            assert_eq!(kinds(&body), ["right-to-left text"], "{body}");
        }
        // Hidden by its character style.
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        let document = format!(
            r#"<w:p {w}><w:r><w:t>a</w:t></w:r><w:r><w:rPr><w:rStyle w:val="Hidden"/><w:rtl/></w:rPr><w:t>b</w:t></w:r></w:p>"#
        );
        let styles = format!(
            r#"<w:style {w} w:type="character" w:styleId="Hidden"><w:rPr><w:vanish/></w:rPr></w:style>"#
        );
        let scanned = scan_bytes(package_with(
            &document,
            ["", "", ""],
            "",
            &styles,
            [&format!("{rel}/settings"), &format!("{rel}/styles")],
        ))
        .unwrap();
        assert!(scanned.kinds.is_empty(), "{scanned:?}");
    }

    /// #675: a paragraph hidden whole, its mark and every run hidden, shows nothing in Word
    /// and the translation lists nothing for it (#666): nothing it holds is found, but for
    /// what its section's properties give, which Word applies.
    #[test]
    fn a_paragraph_hidden_whole_is_not_found() {
        let mark = r#"<w:pPr><w:bidi/><w:framePr w:w="10"/><w:rPr><w:vanish/></w:rPr></w:pPr>"#;
        let hidden = r#"<w:r><w:rPr><w:vanish/><w:rtl/></w:rPr><w:t>a</w:t></w:r>"#;
        let shown = "<w:r><w:t>a</w:t></w:r>";
        for body in [
            format!("<w:p>{mark}{hidden}</w:p>"),
            format!("<w:p>{mark}</w:p>"),
            format!(r#"<w:p>{mark}<w:hyperlink r:id="rId9">{hidden}</w:hyperlink></w:p>"#),
        ] {
            assert!(kinds(&body).is_empty(), "{body}");
        }
        let found = ["text frame", "right-to-left text"];
        // A run that shows, inside a link too, or an equation, keeps it.
        assert_eq!(kinds(&format!("<w:p>{mark}{hidden}{shown}</w:p>")), found);
        assert_eq!(
            kinds(&format!(
                r#"<w:p>{mark}<w:hyperlink r:id="rId9">{shown}</w:hyperlink></w:p>"#
            )),
            found
        );
        assert_eq!(
            kinds(&format!("<w:p>{mark}<m:oMath/></w:p>")),
            ["equation", "text frame", "right-to-left text"]
        );
        // So does a mark that is not hidden.
        for off in [
            r#"<w:vanish w:val="0"/>"#,
            r#"<w:vanish w:val="false"/>"#,
            "",
        ] {
            let body = format!("<w:p>{}{hidden}</w:p>", mark.replace("<w:vanish/>", off));
            assert_eq!(kinds(&body), found, "{body}");
        }
        // What was found before it stays found, and so does what is found after it.
        let frame = r#"<w:p><w:pPr><w:framePr w:w="10"/></w:pPr></w:p>"#;
        let chart = graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", "");
        assert_eq!(
            kinds(&format!("{frame}<w:p>{mark}{hidden}</w:p>{chart}")),
            ["chart", "text frame"]
        );
        // Its section's properties are found, also a kind its hidden content holds too.
        let section = |content: &str| {
            format!(
                r#"<w:p><w:pPr><w:framePr w:w="10"/><w:textDirection w:val="btLr"/><w:rPr><w:vanish/></w:rPr><w:sectPr>{content}</w:sectPr></w:pPr>{hidden}</w:p>"#
            )
        };
        assert!(kinds(&section("")).is_empty());
        assert_eq!(
            kinds(&section(r#"<w:lnNumType w:countBy="1"/>"#)),
            ["line numbers"]
        );
        let continuous = format!("<w:p/><w:sectPr>{CONTINUOUS}</w:sectPr>");
        assert_eq!(
            kinds(&(section(r#"<w:cols w:num="2"/>"#) + &continuous)),
            ["continuous section in columns"]
        );
        assert_eq!(
            kinds(&section(r#"<w:textDirection w:val="tbRl"/>"#)),
            ["vertical text"]
        );
        // A paragraph hidden whole in a text box that shows, and one whose run shows.
        let in_box = |runs: &str| {
            shape(&format!(
                "<wps:txbx><w:txbxContent><w:p>{mark}{runs}</w:p></w:txbxContent></wps:txbx>"
            ))
        };
        assert!(kinds(&in_box(hidden)).is_empty());
        assert_eq!(kinds(&in_box(shown)), ["text frame", "right-to-left text"]);
    }

    /// #675: the styles hide text as the translation reads them: a character style, a
    /// paragraph style, the default paragraph style and the document defaults, each style
    /// with those it is based on, each turning the defaults' value over, and direct
    /// formatting setting it.
    #[test]
    fn styles_hide_text_as_the_translation_reads_them() {
        let styles = concat!(
            r#"<w:style w:type="character" w:styleId="Hidden"><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="character" w:styleId="Child"><w:basedOn w:val="Hidden"/></w:style>"#,
            r#"<w:style w:type="character" w:styleId="Hidden"/>"#,
            r#"<w:style w:type="character" w:styleId="Changed"><w:rPr><w:rPrChange><w:rPr><w:vanish/></w:rPr></w:rPrChange></w:rPr></w:style>"#,
            r#"<w:style w:type="character" w:styleId="DefaultParagraphFont"><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="character" w:styleId="OnParagraph"><w:basedOn w:val="HiddenText"/></w:style>"#,
            r#"<w:style w:type="character" w:styleId="IntoCycle"><w:basedOn w:val="CycleB"/></w:style>"#,
            r#"<w:style w:type="character" w:styleId="CycleA"><w:basedOn w:val="CycleB"/></w:style>"#,
            r#"<w:style w:type="character" w:styleId="CycleB"><w:basedOn w:val="CycleA"/><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="character" w:styleId="TwoBases"><w:basedOn w:val="Hidden"/><w:basedOn w:val="Nothing"/></w:style>"#,
            r#"<w:style w:styleId=""><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:styleId="HiddenText"><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="paragraph" w:styleId="Shown"><w:basedOn w:val="HiddenText"/><w:rPr><w:vanish w:val="0"/></w:rPr></w:style>"#,
            r#"<w:style w:type="paragraph" w:styleId="Table"><w:basedOn w:val="TableHidden"/></w:style>"#,
            r#"<w:style w:type="table" w:styleId="TableHidden"><w:rPr><w:vanish/></w:rPr></w:style>"#,
        );
        let scan = |styles: &str, body: &str| scan_bytes(document(body, "", styles)).unwrap().kinds;
        let object = |paragraph: &str, run: &str| {
            format!(
                r#"<w:p><w:pPr><w:pStyle w:val="{paragraph}"/></w:pPr><w:r><w:rPr><w:rStyle w:val="{run}"/></w:rPr><w:object/></w:r></w:p>"#
            )
        };
        let hidden = |paragraph: &str, run: &str| scan(styles, &object(paragraph, run)).is_empty();
        // A character style hides, and one based on it, the first style of an id and the
        // first w:basedOn of a style counting.
        assert!(hidden("", "Hidden"));
        assert!(hidden("", "Child"));
        assert!(hidden("", "TwoBases"));
        // A style without an id is not read, so a w:pStyle without one names no style.
        assert!(!hidden("", ""));
        // A paragraph style hides its runs, and one based on it unless it turns w:vanish
        // off.
        assert!(hidden("HiddenText", ""));
        assert!(!hidden("Shown", ""));
        // Each style turns the value over: hidden by both, the text shows.
        assert!(!hidden("HiddenText", "Hidden"));
        // Not hidden: formatting a revision replaced, a style whose children Word ignores,
        // a style based on one of another kind, a style on a cycle of w:basedOn without a
        // w:vanish of its own, an unknown style.
        for run in [
            "Changed",
            "DefaultParagraphFont",
            "OnParagraph",
            "CycleA",
            "Nothing",
        ] {
            assert!(!hidden("", run), "{run}");
        }
        assert!(!hidden("Table", ""));
        // A style on a cycle with a w:vanish of its own hides, and so does one based on it.
        assert!(hidden("", "CycleB"));
        assert!(hidden("", "IntoCycle"));
        // Direct formatting sets the value; one that is not on/off gives none.
        for (value, shows) in [("0", true), ("false", true), ("off", true), ("yes", false)] {
            let body = object("", "Hidden").replace(
                "</w:rPr>",
                &format!(r#"<w:vanish w:val="{value}"/></w:rPr>"#),
            );
            assert_eq!(scan(styles, &body).is_empty(), !shows, "{value}");
        }
        // A paragraph without w:pStyle, or with one that names no paragraph style, takes
        // the default paragraph style: the last marked default.
        let defaults = concat!(
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="First"/>"#,
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="paragraph" w:default="0" w:styleId="NotDefault"/>"#,
            r#"<w:style w:type="character" w:styleId="Character"/>"#,
        );
        for paragraph in ["", "Character", "Nothing"] {
            let body = object(paragraph, "");
            assert!(scan(defaults, &body).is_empty(), "{paragraph}");
        }
        assert_eq!(
            scan(defaults, &object("NotDefault", "")),
            ["embedded object"]
        );
        // The document defaults hide all text; a style that hides too turns nothing over,
        // one that does not shows its text. Only the first w:docDefaults counts.
        let hiding_defaults = concat!(
            r#"<w:docDefaults><w:rPrDefault><w:rPr><w:vanish/></w:rPr></w:rPrDefault></w:docDefaults>"#,
            r#"<w:docDefaults><w:rPrDefault><w:rPr><w:vanish w:val="0"/></w:rPr></w:rPrDefault></w:docDefaults>"#,
            r#"<w:style w:type="character" w:styleId="Hidden"><w:rPr><w:vanish/></w:rPr></w:style>"#,
            r#"<w:style w:type="character" w:styleId="Shown"><w:rPr><w:vanish w:val="0"/></w:rPr></w:style>"#,
        );
        assert!(scan(hiding_defaults, &object("", "")).is_empty());
        assert!(scan(hiding_defaults, &object("", "Hidden")).is_empty());
        assert_eq!(
            scan(hiding_defaults, &object("", "Shown")),
            ["embedded object"]
        );
        // A paragraph hidden whole by its style, its mark and its runs.
        let framed = r#"<w:p><w:pPr><w:pStyle w:val="HiddenText"/><w:framePr w:w="10"/></w:pPr><w:r><w:t>a</w:t></w:r></w:p>"#;
        assert!(scan(styles, framed).is_empty());
        // The mark's own character style hides it too, and turns its paragraph style's
        // value over.
        let mark = |paragraph: &str, run: &str| {
            format!(
                r#"<w:p><w:pPr><w:pStyle w:val="{paragraph}"/><w:framePr w:w="10"/><w:rPr><w:rStyle w:val="{run}"/></w:rPr></w:pPr></w:p>"#
            )
        };
        assert!(scan(styles, &mark("", "Hidden")).is_empty());
        assert_eq!(scan(styles, &mark("HiddenText", "Hidden")), ["text frame"]);
    }

    /// #675: hidden text in Strict names, with styles of Strict names in a styles part that
    /// Strict's relationship type names.
    /// A `w:pStyle` that names a numbering style takes no `w:vanish` from it, as the reader
    /// reads a numbering style as no paragraph style; the same style typed as a paragraph
    /// style hides the object.
    #[test]
    fn a_numbering_style_named_as_a_paragraph_style_does_not_hide() {
        let document = r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:pPr><w:pStyle w:val="Hiding"/></w:pPr><w:r><w:t>x</w:t></w:r><w:r><w:object/></w:r></w:p>"#;
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let scan = |kind: &str| {
            let styles = format!(
                r#"<w:style xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" w:type="{kind}" w:styleId="Hiding"><w:rPr><w:vanish/></w:rPr></w:style>"#
            );
            scan_bytes(package_with(
                document,
                ["", "", ""],
                "",
                &styles,
                [&format!("{rel}/settings"), &format!("{rel}/styles")],
            ))
            .unwrap()
            .kinds
        };
        assert_eq!(scan("numbering"), ["embedded object"]);
        assert!(scan("paragraph").is_empty());
    }

    #[test]
    fn hidden_text_is_read_in_strict_names_too() {
        let strict = r#"xmlns:sw="http://purl.oclc.org/ooxml/wordprocessingml/main""#;
        let object = |properties: &str| {
            format!(
                r#"<sw:p {strict}><sw:r><sw:rPr>{properties}</sw:rPr><sw:object/></sw:r></sw:p>"#
            )
        };
        assert!(kinds(&object("<sw:vanish/>")).is_empty());
        assert_eq!(
            kinds(&object(r#"<sw:vanish sw:val="0"/>"#)),
            ["embedded object"]
        );
        let paragraph = format!(
            r#"<sw:p {strict}><sw:pPr><sw:framePr sw:w="10"/><sw:rPr><sw:vanish/></sw:rPr></sw:pPr></sw:p>"#
        );
        assert!(kinds(&paragraph).is_empty());
        let styles = format!(
            r#"<sw:style {strict} sw:type="character" sw:styleId="Hidden"><sw:rPr><sw:vanish/></sw:rPr></sw:style>"#
        );
        let rel = "http://purl.oclc.org/ooxml/officeDocument/relationships";
        let scanned = scan_bytes(package_with(
            &object(r#"<sw:rStyle sw:val="Hidden"/>"#),
            ["", "", ""],
            "",
            &styles,
            [&format!("{rel}/settings"), &format!("{rel}/styles")],
        ))
        .unwrap();
        assert!(scanned.kinds.is_empty(), "{scanned:?}");
    }

    /// Text wrapped around a floating object is found where the layout does not lay it out:
    /// in a header, a table cell or a text box, tight or through, and around an object the
    /// translation leaves out; not around a picture or a text box of the body.
    #[test]
    fn text_wrapping_is_found_where_the_layout_does_not_lay_it_out() {
        let square = anchored("<wp:wrapSquare/>");
        assert_eq!(
            scan_bytes(document("<w:p/>", &square, "")).unwrap().kinds,
            ["text wrapping"]
        );
        assert!(kinds(&square).is_empty());
        let in_box = shape(&format!(
            "<wps:txbx><w:txbxContent>{square}</w:txbxContent></wps:txbx>"
        ));
        assert_eq!(kinds(&in_box), ["text wrapping", "text box content"]);
        // A chart and a shape without text, which the translation leaves out.
        let chart = r#"<w:p><w:r><w:drawing><wp:anchor><wp:wrapTopAndBottom/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#;
        assert_eq!(kinds(chart), ["chart", "text wrapping"]);
        let wsp = r#"<w:p><w:r><w:drawing><wp:anchor><wp:wrapSquare/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp/></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#;
        assert_eq!(kinds(wsp), ["shape", "text wrapping"]);
        assert_eq!(
            kinds(&pict(r#"<v:rect><w10:wrap type="square"/></v:rect>"#)),
            ["shape", "text wrapping"]
        );
        // Wrapping not inside an object the scan keeps counts too.
        assert_eq!(
            kinds(&pict(r#"<w10:wrap type="topAndBottom"/>"#)),
            ["text wrapping"]
        );
        // A picture and a text box of the body, after a cell that wraps text around its own.
        let cell = format!("<w:tbl><w:tr><w:tc>{square}</w:tc></w:tr></w:tbl>");
        assert_eq!(kinds(&format!("{cell}{square}")), ["text wrapping"]);
        assert!(kinds(&format!("<w:tbl><w:tr><w:tc/></w:tr></w:tbl>{square}")).is_empty());
    }

    /// Headers of a type Word does not show are not read: first-page ones without a title
    /// page, even-page ones without w:evenAndOddHeaders, and those no section names.
    #[test]
    fn only_the_headers_word_shows_are_read() {
        let chart = graphic("http://schemas.openxmlformats.org/drawingml/2006/chart", "");
        let equation = "<w:p><m:oMath/></w:p>";
        let ruby = "<w:p><w:r><w:ruby/></w:r></w:p>";
        let headers = [chart.as_str(), equation, ruby];
        let body = |title: bool| {
            format!(
                r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId3"/><w:headerReference w:type="first" r:id="rId4"/><w:headerReference w:type="even" r:id="rId5"/>{}</w:sectPr>"#,
                if title { "<w:titlePg/>" } else { "" }
            )
        };
        let scan = |title: bool, settings: &str| {
            scan_bytes(package(&body(title), headers, settings, ""))
                .unwrap()
                .kinds
        };
        assert_eq!(scan(false, ""), ["chart"]);
        assert_eq!(scan(true, ""), ["chart", "equation"]);
        let off = body(false).replace("</w:sectPr>", r#"<w:titlePg w:val="0"/></w:sectPr>"#);
        assert_eq!(
            scan_bytes(package(&off, headers, "", "")).unwrap().kinds,
            ["chart"],
            "a title page turned off"
        );
        assert_eq!(scan(false, "<w:evenAndOddHeaders/>"), ["chart", "ruby"]);
        assert_eq!(
            scan(false, r#"<w:evenAndOddHeaders w:val="0"/>"#),
            ["chart"]
        );
        assert_eq!(
            scan(false, r#"<w:titlePg/><w:evenAndOddHeaders w:val="false"/>"#),
            ["chart"],
            "a title page is a section's"
        );
        // A title page of a later section shows the first-page header too.
        let two = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="first" r:id="rId4"/></w:sectPr></w:pPr></w:p><w:p/><w:sectPr><w:titlePg/></w:sectPr>"#;
        assert_eq!(
            scan_bytes(package(two, headers, "", "")).unwrap().kinds,
            ["equation"]
        );
        // A title page is a section's own: section 2, without one, names a first-page
        // header no page shows, while section 1's title page shows no first-page header.
        let own = r#"<w:p><w:pPr><w:sectPr><w:titlePg/></w:sectPr></w:pPr></w:p><w:p/><w:sectPr><w:headerReference w:type="first" r:id="rId4"/></w:sectPr>"#;
        let scanned = scan_bytes(package(own, headers, "", "")).unwrap();
        assert!(scanned.kinds.is_empty(), "{scanned:?}");
        assert!(
            scanned
                .stories_not_shown
                .contains(&"first-page-header".to_owned())
        );
        // A section's own header of a type takes the place of the one before: both
        // sections' headers are shown.
        let replaced = r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId3"/></w:sectPr></w:pPr></w:p><w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId4"/></w:sectPr>"#;
        assert_eq!(
            scan_bytes(package(replaced, headers, "", ""))
                .unwrap()
                .kinds,
            ["chart", "equation"]
        );
        // The settings part may be named by Strict's relationship type.
        let strict_settings = scan_bytes(package_with(
            &body(false),
            headers,
            "<w:evenAndOddHeaders/>",
            "",
            [
                "http://purl.oclc.org/ooxml/officeDocument/relationships/settings",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
            ],
        ))
        .unwrap();
        assert_eq!(strict_settings.kinds, ["chart", "ruby"]);
        // No section names a header: none is read.
        assert!(
            scan_bytes(package("<w:p/>", headers, "", ""))
                .unwrap()
                .kinds
                .is_empty()
        );
    }

    /// Strict documents name the same content in other namespaces.
    #[test]
    fn strict_names_are_read_as_transitional_ones() {
        let strict = r#"xmlns:sw="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:sa="http://purl.oclc.org/ooxml/drawingml/main" xmlns:swp="http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing" xmlns:sm="http://purl.oclc.org/ooxml/officeDocument/math" xmlns:sr="http://purl.oclc.org/ooxml/officeDocument/relationships""#;
        let cases = [
            (
                r#"<sw:p><sw:r><sw:drawing><swp:inline><sa:graphic><sa:graphicData uri="http://purl.oclc.org/ooxml/drawingml/chart"/></sa:graphic></swp:inline></sw:drawing></sw:r></sw:p>"#,
                vec!["chart"],
            ),
            (
                r#"<sw:p><sw:r><sw:drawing><swp:inline><sa:graphic><sa:graphicData uri="http://purl.oclc.org/ooxml/drawingml/diagram"/></sa:graphic></swp:inline></sw:drawing></sw:r></sw:p>"#,
                vec!["SmartArt"],
            ),
            (
                r#"<sw:p><sw:r><sw:drawing><swp:anchor><swp:wrapSquare/><sa:graphic><sa:graphicData uri="x"><sa:blip sr:embed="rId1"/></sa:graphicData></sa:graphic></swp:anchor></sw:drawing></sw:r></sw:p>"#,
                vec!["picture format", "text wrapping"],
            ),
            (r#"<sw:p><sm:oMath/></sw:p>"#, vec!["equation"]),
            (
                r#"<sw:tbl><sw:tr><sw:tc><sw:tcPr><sw:textDirection sw:val="tb"/></sw:tcPr></sw:tc></sw:tr></sw:tbl>"#,
                vec![],
            ),
            (
                r#"<sw:tbl><sw:tr><sw:tc><sw:tcPr><sw:textDirection sw:val="tbV"/></sw:tcPr></sw:tc></sw:tr></sw:tbl>"#,
                vec![],
            ),
            (
                r#"<sw:tbl><sw:tr><sw:tc><sw:tcPr><sw:textDirection sw:val="rl"/></sw:tcPr></sw:tc></sw:tr></sw:tbl>"#,
                vec!["vertical text"],
            ),
            (
                r#"<sw:tbl><sw:tr><sw:tc><sw:tcPr><sw:textDirection sw:val="lr"/></sw:tcPr></sw:tc></sw:tr></sw:tbl>"#,
                vec!["vertical text"],
            ),
        ];
        for (content, expected) in cases {
            let body = format!(r#"<w:p {strict}>{content}</w:p>"#);
            assert_eq!(kinds(&body), expected, "{content}");
        }
    }

    /// The stories of Word's formatting export of the kinds and types no section shows,
    /// through the sections in order.
    #[test]
    fn the_stories_of_types_no_section_shows_are_named() {
        let not_shown = |body: &str, settings: &str| {
            scan_bytes(package(body, ["", "", ""], settings, ""))
                .unwrap()
                .stories_not_shown
        };
        let refs = r#"<w:headerReference w:type="default" r:id="rId3"/><w:headerReference w:type="first" r:id="rId4"/><w:footerReference w:type="even" r:id="rId5"/>"#;
        assert_eq!(
            not_shown(&format!("<w:p/><w:sectPr>{refs}</w:sectPr>"), ""),
            [
                "first-page-header",
                "even-pages-header",
                "primary-footer",
                "first-page-footer",
                "even-pages-footer"
            ]
        );
        assert_eq!(
            not_shown(
                &format!("<w:p/><w:sectPr>{refs}<w:titlePg/></w:sectPr>"),
                "<w:evenAndOddHeaders/>"
            ),
            ["even-pages-header", "primary-footer", "first-page-footer"]
        );
        assert_eq!(not_shown("<w:p/>", "").len(), 6);
    }

    /// What a group of shapes, a canvas or an object shown by a drawing holds is left out
    /// with it.
    #[test]
    fn what_objects_left_out_whole_hold_is_not_read() {
        let canvas = graphic(
            "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
            "<wpc:wpc><wps:wsp><wps:txbx><w:txbxContent><w:tbl/></w:txbxContent></wps:txbx></wps:wsp></wpc:wpc>",
        );
        assert_eq!(kinds(&canvas), ["shape"]);
        let object = format!(
            "<w:p><w:r><w:object>{}</w:object></w:r></w:p>",
            r#"<w:drawing><wp:inline><a:graphic><a:graphicData uri="x"><a:blip r:embed="rId1"/></a:graphicData></a:graphic></wp:inline></w:drawing>"#
        );
        assert_eq!(kinds(&object), ["embedded object"]);
        // A drawing beside a preview picture still leaves the object out.
        let both = pict("").replace(
            "<w:pict></w:pict>",
            r#"<w:object><v:shape><v:imagedata r:id="rId2"/></v:shape><w:drawing/></w:object>"#,
        );
        assert_eq!(kinds(&both), ["embedded object"]);
    }

    /// What a group of shapes holds is left out with it: only the group is found.
    #[test]
    fn the_content_of_groups_is_not_read() {
        let in_group = shape("<wps:txbx><w:txbxContent><w:tbl/></w:txbxContent></wps:txbx>")
            .replace("<wps:wsp>", "<wpg:wgp><wps:wsp>")
            .replace("</wps:wsp>", "</wps:wsp></wpg:wgp>");
        assert_eq!(kinds(&in_group), ["shape"]);
        let vml = pict(
            r#"<v:group><v:shape><v:imagedata r:id="rId1"/><v:textbox style="mso-next-textbox:#b"/></v:shape></v:group>"#,
        );
        assert_eq!(kinds(&vml), ["shape"]);
    }

    #[test]
    fn damaged_markup_is_an_error() {
        let error = scan_bytes(document("<w:p>", "", "")).unwrap_err();
        assert!(error.starts_with("/word/document.xml: "), "{error}");
        let error = scan_bytes(document("<w:p/>", "", "<w:style>")).unwrap_err();
        assert!(error.starts_with("/word/styles.xml: "), "{error}");
        assert!(scan_bytes(b"not a zip".to_vec()).is_err());
        assert!(scan(std::path::Path::new("/nonexistent/a.docx")).is_err());
    }

    /// Each kind is named by the messages the layout and the translation write for it at
    /// the time of writing, and not by messages about something else that share a word.
    #[test]
    fn each_kind_is_named_by_its_own_messages_only() {
        let named = [
            (
                "chart",
                "a drawing that shows no picture (a shape, chart or group) is left out",
            ),
            (
                "SmartArt",
                "a drawing that shows no picture (a shape, chart or group) is left out",
            ),
            (
                "shape",
                "a VML drawing that shows no picture or text box (a shape or group) is left out (w:pict)",
            ),
            (
                "shape",
                "a group of VML shapes is left out, with the text boxes in it (w:pict)",
            ),
            (
                "embedded object",
                "an embedded object without a preview picture is left out (w:object)",
            ),
            ("equation", "an equation is left out"),
            (
                "picture format",
                "pictures in gif format are drawn as grey boxes",
            ),
            (
                "continuous section in columns",
                "a continuous section with another page size, other margins or several columns, or after columns, starts on a new page",
            ),
            (
                "continuous section in columns",
                "text in columns that endnotes follow is laid out in one column, as are the endnotes",
            ),
            (
                "document grid",
                "the document grid (w:docGrid) is not followed, here and in every other section that has one",
            ),
            (
                "document grid",
                "spacing in line units on a document grid keeps its value in points",
            ),
            (
                "line numbers",
                "line numbers (w:lnNumType) are not drawn, here and in every other section that has them",
            ),
            (
                "page borders",
                "page borders (w:pgBorders) are not drawn, here and in every other section that has them",
            ),
            (
                "text frame",
                "a text frame (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
            ),
            (
                "text frame",
                "a drop cap (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
            ),
            (
                "floating table",
                "floating tables are laid out in the text where they are anchored",
            ),
            (
                "vertical alignment",
                "the body text of a section is laid out from the top of its pages, whatever its vertical alignment",
            ),
            (
                "text wrapping",
                "text does not wrap around floating objects yet: it runs over or under them",
            ),
            (
                "text wrapping",
                "floating objects in table cells are not drawn yet",
            ),
            (
                "text wrapping",
                "text does not wrap around the floating objects of headers, footers and notes yet: it runs over or under them",
            ),
            (
                "text wrapping",
                "text wrapped tight or through a floating object goes around its frame, not its outline",
            ),
            (
                "vertical text",
                "vertical text in table cells is laid out horizontally",
            ),
            (
                "vertical text",
                "vertical text (w:textDirection) is laid out horizontally, here and in every other section that has it",
            ),
            (
                "vertical text",
                "vertical text in a text box (wps:bodyPr vert, or layout-flow in VML) is drawn across, here and wherever else the document has some",
            ),
            (
                "rotated text box",
                "a turned text box (a:xfrm rot, or rotation in VML) is drawn upright, here and wherever else the document has one",
            ),
            (
                "linked text box",
                "a chain of linked text boxes (wps:linkedTxbx, or mso-next-textbox in VML) is drawn with all its text in its first box",
            ),
            (
                "text box without wrapping",
                "the text of a text box that does not wrap it (wps:bodyPr wrap=\"none\", or mso-wrap-style:none in VML) is drawn on one line past the sides of the box, whose frame is as wide as written, here and wherever else the document has one",
            ),
            ("text box content", "tables in text boxes are not drawn yet"),
            (
                "text box content",
                "floating objects in text boxes are not drawn",
            ),
            (
                "right-to-left text",
                "right-to-left text is laid out from left to right, its characters in the order they are stored",
            ),
            (
                "right-to-left text",
                "a right-to-left paragraph (w:bidi) is laid out left to right, here and wherever else the document has one",
            ),
            (
                "right-to-left text",
                "right-to-left tables are laid out left to right",
            ),
            (
                "text fitting",
                "the cell's text fitting (w:tcFitText) is not applied",
            ),
        ];
        for (kind, message) in named {
            assert!(names(message, words(kind).unwrap()), "{kind}: {message}");
        }
        let others = [
            (
                "vertical text",
                "rows that a vertically merged cell ties together are not split across pages",
            ),
            (
                "rotated text box",
                "turned or mirrored EMF and WMF pictures are drawn upright and not mirrored",
            ),
            (
                "picture format",
                "a picture is drawn as a grey box: the PNG data is damaged",
            ),
            (
                "continuous section in columns",
                "columns that a continuous section follows are not balanced: each is filled before the next",
            ),
            (
                "continuous section in columns",
                "the columns of a text box (numCol) are drawn as one, here and wherever else the document has them",
            ),
            (
                "text box content",
                "a text box shaped other than as a rectangle (a:prstGeom other than rect) is drawn as a rectangle",
            ),
            ("text wrapping", "paragraph borders are not drawn yet"),
            // What the layout reports where the body's text goes around an object as Word's
            // does not: the scan does not find that content, so these name none.
            (
                "text wrapping",
                "text above the paragraph that anchors a floating object does not wrap around it yet: it runs over or under it",
            ),
            (
                "text wrapping",
                "tables do not wrap around floating objects yet: a table that reaches one runs over or under it",
            ),
            (
                "shape",
                "a text box shaped other than as a rectangle (a:prstGeom other than rect) is drawn as a rectangle",
            ),
            (
                "line numbers",
                "list numbers in a format the layout does not write are written in decimal",
            ),
        ];
        for (kind, message) in others {
            assert!(!names(message, words(kind).unwrap()), "{kind}: {message}");
        }
    }

    #[test]
    fn entries_name_content_by_their_words() {
        let wrapping = words("text wrapping").unwrap();
        assert!(names(
            "Text does not WRAP around floating objects yet",
            wrapping
        ));
        assert!(names(
            "floating objects in table cells are not drawn yet",
            wrapping
        ));
        assert!(!names("paragraph borders are not drawn yet", wrapping));
        let frames = words("text frame").unwrap();
        assert!(names(
            "a drop cap (w:framePr) is laid out as an ordinary paragraph",
            frames
        ));
        assert!(names(
            "a text frame (w:framePr) is laid out as an ordinary paragraph",
            frames
        ));
        assert_eq!(words("no such kind"), None);
        for (name, words) in KINDS {
            assert!(!words.is_empty(), "{name}");
            for word in words {
                assert_eq!(*word, word.to_lowercase(), "{name}");
            }
        }
    }
}
