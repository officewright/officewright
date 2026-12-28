//! The fonts of a layout run: which face each family and style resolves to, the faces
//! loaded once each, and the faces that have a character the chosen one lacks.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use officewright_font::{
    FaceId, FontBook, FontRequest, FontResolver, GenericFamily, GlyphId, Resolution, ResolutionKind,
};
use unicode_script::{Script, UnicodeScript};

use crate::ir::{Document, FontDescription, FontDesign};
use crate::metrics::StandInLine;
use crate::report::{LayoutReport, Location, ReportKind};
use crate::shape::ShapingFace;
use crate::symbol::SymbolFont;

/// The face a family and style resolve to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Choice {
    /// `None` when the book has no font at all.
    pub(crate) face: Option<FaceId>,
    /// The face is not bold, so bold is drawn by stroking the outlines.
    pub(crate) synthetic_bold: bool,
    /// The face is not italic, so italic is drawn by slanting the glyphs.
    pub(crate) synthetic_italic: bool,
    /// The face is the family itself (or the font Windows takes for its name), not a
    /// substitute or a fallback.
    pub(crate) installed: bool,
    /// The face stands in for a font whose PDF Word writes with its typographic ascent
    /// (Carlito for Calibri), so its text is drawn with a PDF font that gives the face's
    /// own typographic ascent
    /// ([`Resolution::typographic_ascent`](officewright_font::Resolution::typographic_ascent)).
    pub(crate) typographic_ascent: bool,
    /// How high its lines are and where their baseline is, where the face stands in for a
    /// font whose line height is known
    /// ([`Resolution::line_height`](officewright_font::Resolution::line_height),
    /// [`Resolution::line_baseline`](officewright_font::Resolution::line_baseline)).
    pub(crate) line_height: Option<StandInLine>,
}

impl Choice {
    /// The face of `resolution`, on lines of its own height.
    fn of(resolution: &Resolution) -> Self {
        Self {
            face: resolution.face(),
            synthetic_bold: resolution.synthetic_bold(),
            synthetic_italic: resolution.synthetic_italic(),
            // The family itself, or the font Windows takes for its name; a synthesized
            // style does not make it another font.
            installed: matches!(
                resolution.kind(),
                ResolutionKind::Exact | ResolutionKind::Alias
            ),
            typographic_ascent: resolution.typographic_ascent(),
            line_height: None,
        }
    }
}

/// The fonts of a layout run.
pub(crate) struct Fonts<'a> {
    resolver: FontResolver<'a>,
    /// What the document says about the fonts it names, by name in lower case.
    described: HashMap<String, FontDescription>,
    /// The choices made so far, by family as asked for, each for neither bold nor italic,
    /// bold, italic, and both: text asks for each character.
    choices: HashMap<String, [Option<Choice>; 4]>,
    /// The fonts for what a chosen face lacks ([`rest`](Self::rest)), by family, bold and
    /// italic.
    rests: HashMap<(String, bool, bool), Option<Choice>>,
    /// Every face loaded so far; `None` for one whose file could not be read.
    faces: HashMap<FaceId, Option<Arc<ShapingFace>>>,
    /// The faces that have a character, best first, by character, style and the first
    /// word of the requested family.
    covering: HashMap<(char, bool, bool, String), Vec<FaceId>>,
    /// The families and the fallbacks reported for them.
    fallbacks: HashSet<(String, String)>,
    /// The characters no font has, by script, with the place of the first.
    missing: BTreeMap<&'static str, (Location, BTreeSet<char>)>,
    /// What is reported once per layout run.
    reported: HashSet<String>,
    report: LayoutReport,
}

impl<'a> Fonts<'a> {
    pub(crate) fn new(book: &'a FontBook) -> Self {
        Self {
            resolver: FontResolver::new(book),
            described: HashMap::new(),
            choices: HashMap::new(),
            rests: HashMap::new(),
            faces: HashMap::new(),
            covering: HashMap::new(),
            missing: BTreeMap::new(),
            fallbacks: HashSet::new(),
            reported: HashSet::new(),
            report: LayoutReport::default(),
        }
    }

    /// The fonts of `book` for laying out `document`, which says what its fonts are like.
    pub(crate) fn for_document(book: &'a FontBook, document: &Document) -> Self {
        let mut fonts = Self::new(book);
        for font in document.fonts() {
            fonts
                .described
                .entry(font.name().trim().to_lowercase())
                .or_insert_with(|| font.clone());
        }
        fonts
    }

    /// The face for `family` in bold and italic, as the resolver chooses it
    /// ([`request`](Self::request)).
    pub(crate) fn choose(&mut self, family: &str, bold: bool, italic: bool) -> Choice {
        let style = usize::from(bold) | (usize::from(italic) << 1);
        let chosen = self
            .choices
            .get(family)
            .and_then(|styles| styles.get(style));
        if let Some(Some(choice)) = chosen {
            return *choice;
        }
        let choice = self.resolve(family, bold, italic);
        let styles = self.choices.entry(family.to_owned()).or_default();
        if let Some(slot) = styles.get_mut(style) {
            *slot = Some(choice);
        }
        choice
    }

    /// The request for `family` in bold and italic. For a family that is not installed,
    /// Word takes the font of the other name the document's font table gives (Calibri for
    /// Public Sans in `form-gsa-dira-dias-template`, Times New Roman for Helvetica Neue in
    /// `contract-hhs-performance-work-statement`), and Times New Roman where the table says
    /// nothing about the design (Helvetica Neue in `contract-hhs-teaming-agreement`). That
    /// it takes Times New Roman for a font the table does not list too, and a common font
    /// of the design where the table gives one, are hypotheses: no reference has such a
    /// font missing. What is known of either name counts before the table's design, since
    /// Word has the common fonts, and other programs give wrong designs for them.
    fn request(&self, family: &str, bold: bool, italic: bool) -> FontRequest {
        let request = FontRequest::new(family)
            .bold(bold)
            .italic(italic)
            .generic_if_unknown(GenericFamily::Serif)
            .character_fallback(true);
        // No other font has the pictures of a symbol font, and Word has the common ones: a
        // code that no table maps ([`SymbolFont`]) is drawn as a character of a font
        // without serifs.
        if SymbolFont::of(family).is_some() {
            return request.generic(GenericFamily::SansSerif);
        }
        let Some(font) = self.described.get(&family.trim().to_lowercase()) else {
            return request;
        };
        let request = match font.design() {
            FontDesign::Unknown => request,
            FontDesign::Serif => request.generic_if_unknown(GenericFamily::Serif),
            FontDesign::SansSerif | FontDesign::Symbol => {
                request.generic_if_unknown(GenericFamily::SansSerif)
            }
            FontDesign::Monospace => request.generic_if_unknown(GenericFamily::Monospace),
        };
        match font.alternative_name() {
            Some(name) => request.alternative(name),
            None => request,
        }
    }

    fn resolve(&mut self, family: &str, bold: bool, italic: bool) -> Choice {
        let request = self.request(family, bold, italic);
        let resolution = self.resolver.resolve(&request).clone();
        let line_height = resolution.line_height().and_then(|height| {
            let face = self.face(resolution.face()?)?;
            StandInLine::new(face.face(), height, resolution.line_baseline())
        });
        Choice {
            line_height,
            ..Choice::of(&resolution)
        }
    }

    /// The font for the characters of `family` in bold and italic that the font chosen for
    /// it lacks, before any other font that has them: the one a caller gets that sets all
    /// its text in one font ([`FontRequest::character_fallback`]), such as Liberation Serif
    /// for Georgia, which Gelasio stands in for without Cyrillic letters. Its lines are as
    /// high as the chosen font's, so that a line may mix the two. `None` where it is the
    /// chosen font itself, as for every family but those.
    pub(crate) fn rest(&mut self, family: &str, bold: bool, italic: bool) -> Option<Choice> {
        let key = (family.to_owned(), bold, italic);
        if let Some(rest) = self.rests.get(&key) {
            return *rest;
        }
        let chosen = self.choose(family, bold, italic);
        let request = self.request(family, bold, italic).character_fallback(false);
        // Not by the resolver, whose report names the chosen font for the family: what this
        // one draws is reported by its characters.
        let resolution = self.resolver.book().resolve(&request);
        let rest = (resolution.face() != chosen.face).then(|| Choice {
            line_height: chosen.line_height,
            ..Choice::of(&resolution)
        });
        self.rests.insert(key, rest);
        rest
    }

    /// The face that draws `ch` of text in `family`, bold and italic as given: `chosen`, the
    /// one chosen for it, or that for what it lacks ([`rest`](Self::rest)); `None` when
    /// neither has the character.
    ///
    /// A face that has only some Greek letters, as Gelasio has the capitals that look like
    /// Latin ones, Ω, μ and π, draws none where the other font has them, so that no Greek
    /// word is set in two fonts.
    pub(crate) fn drawing(
        &mut self,
        ch: char,
        chosen: Choice,
        family: &str,
        bold: bool,
        italic: bool,
    ) -> Option<Choice> {
        let mut has = |choice: &Choice, ch| choice.face.is_some_and(|id| self.has_glyph(id, ch));
        let has_it = has(&chosen, ch);
        if has_it && (ch.script() != Script::Greek || has(&chosen, 'α')) {
            return Some(chosen);
        }
        self.rest(family, bold, italic)
            .filter(|rest| rest.face.is_some_and(|id| self.has_glyph(id, ch)))
            .or(has_it.then_some(chosen))
    }

    /// A loaded face, ready to shape with.
    pub(crate) fn face(&mut self, id: FaceId) -> Option<Arc<ShapingFace>> {
        let book = self.resolver.book();
        let face = self.faces.entry(id).or_insert_with(|| {
            book.load(id)
                .ok()
                .map(|face| Arc::new(ShapingFace::new(face)))
        });
        if face.is_none() {
            let name = book.face(id).and_then(|face| face.path()).map_or_else(
                || "a font in memory".to_owned(),
                |path| path.display().to_string(),
            );
            let message = format!("cannot read {name}; its text is drawn in other fonts");
            if self.reported.insert(message.clone()) {
                self.report
                    .push(ReportKind::FontSubstituted, Location::default(), message);
            }
        }
        face.clone()
    }

    /// Loads face `id` as if HarfRust could not read it, for the tests of what the layout
    /// then does.
    #[cfg(test)]
    pub(crate) fn load_unreadable(&mut self, id: FaceId) {
        let face = self.resolver.book().load(id).ok();
        let face = face.map(|face| Arc::new(ShapingFace::unreadable(face)));
        self.faces.insert(id, face);
    }

    /// Whether face `id` has a glyph for `ch` that the PDF can embed ([`embeddable`]); a
    /// symbol font has one for U+0020 to U+00FF where it has one for U+F020 to U+F0FF, as
    /// Windows finds them.
    ///
    /// [`embeddable`]: Self::embeddable
    pub(crate) fn has_glyph(&mut self, id: FaceId, ch: char) -> bool {
        let Some(face) = self.face(id) else {
            return false;
        };
        let Some(glyph) = face.face().glyph_id(ch) else {
            return false;
        };
        self.embeddable(id, &face, glyph)
    }

    /// Whether the outlines of face `id` can be subset at all: whether subsetting it takes
    /// its `.notdef`, which every subset of it holds ([`embeddable`]). A face that cannot be
    /// read cannot. It does not say that the PDF embeds the face: the PDF font is still
    /// refused for what only it checks, such as a license that forbids embedding.
    ///
    /// [`embeddable`]: Self::embeddable
    pub(crate) fn embeds(&mut self, id: FaceId) -> bool {
        let Some(face) = self.face(id) else {
            return false;
        };
        self.embeddable(id, &face, GlyphId::NOTDEF)
    }

    /// Whether glyph `glyph` of face `id` can go into the PDF: whether subsetting the face
    /// takes it (`FontFace::check_subset_glyph`). A glyph it refuses counts as missing, so
    /// that its text falls back to the next font that has it, as Word shows the text of a
    /// damaged embedded font in another font (#217); the face is reported once, with the
    /// first reason.
    pub(crate) fn embeddable(&mut self, id: FaceId, face: &ShapingFace, glyph: GlyphId) -> bool {
        let Err(err) = face.face().check_subset_glyph(glyph) else {
            return true;
        };
        if self.reported.insert(format!("damaged face {id:?}")) {
            let name = face.face().names().family().unwrap_or("a font").to_owned();
            let mut why = err.to_string();
            let mut cause = std::error::Error::source(&err);
            while let Some(inner) = cause {
                why = format!("{why}: {inner}");
                cause = inner.source();
            }
            self.report.push(
                ReportKind::FontEmbedding,
                Location::default(),
                format!(
                    "some glyphs of {name} cannot be embedded ({why}); their text is drawn in \
                     other fonts, or as the missing-glyph shape"
                ),
            );
        }
        false
    }

    /// A face that has `ch`, for text that asked for `family` in bold and italic: first
    /// the faces of the same style (bold or not, italic or not), then the others; within
    /// each, those whose family shares the requested family's first word ("Noto Sans
    /// CJK" for "Noto Sans") before the rest; then the book's order. Bold or italic that
    /// the face lacks is drawn synthetically.
    pub(crate) fn covering(
        &mut self,
        ch: char,
        family: &str,
        bold: bool,
        italic: bool,
    ) -> Option<Choice> {
        let book = self.resolver.book();
        let first_word = family
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let key = (ch, bold, italic, first_word.clone());
        let candidates = self.covering.entry(key).or_insert_with(|| {
            let mut faces = book.faces_covering(ch);
            faces.sort_by_key(|&id| {
                book.face(id).map_or((true, true), |face| {
                    let style = (face.weight() >= 600) == bold && face.is_italic() == italic;
                    let same_family = !first_word.is_empty()
                        && face
                            .names()
                            .family()
                            .and_then(|name| name.split_whitespace().next())
                            .is_some_and(|word| word.to_lowercase() == first_word);
                    (!style, !same_family)
                })
            });
            faces
        });
        let candidates = candidates.clone();
        let id = candidates.into_iter().find(|&id| self.has_glyph(id, ch))?;
        let book = self.resolver.book();
        let (weight, is_italic) = book
            .face(id)
            .map_or((400, false), |face| (face.weight(), face.is_italic()));
        Some(Choice {
            face: Some(id),
            synthetic_bold: bold && weight < 600,
            synthetic_italic: italic && !is_italic,
            installed: false,
            typographic_ascent: false,
            line_height: None,
        })
    }

    /// Reports that characters of text in `family` are drawn in the face `fallback`, once
    /// per family and fallback, naming the first such character.
    pub(crate) fn report_fallback(
        &mut self,
        family: &str,
        fallback: FaceId,
        ch: char,
        location: &Location,
    ) {
        let name = self.name(fallback);
        if self.fallbacks.insert((family.to_lowercase(), name.clone())) {
            self.report.push(
                ReportKind::FontSubstituted,
                location.clone(),
                format!(
                    "\"{family}\" has no glyph for some characters, such as U+{:04X} '{}'; they \
                     are drawn in \"{name}\"",
                    u32::from(ch),
                    ch.escape_debug()
                ),
            );
        }
    }

    /// Reports that the letters of the script of `ch` in text in `family`, only some of which
    /// the font chosen for it has, are all drawn in the face `other`
    /// ([`drawing`](Self::drawing)).
    pub(crate) fn report_script(
        &mut self,
        family: &str,
        other: FaceId,
        ch: char,
        location: &Location,
    ) {
        let (name, script) = (self.name(other), ch.script().full_name());
        let message = format!(
            "\"{family}\" has glyphs for only some letters of the {script} script; all of them \
             are drawn in \"{name}\""
        );
        self.report_once(ReportKind::FontSubstituted, location, message);
    }

    /// The family name of face `id`, for the report.
    fn name(&self, id: FaceId) -> String {
        let face = self.resolver.book().face(id);
        face.and_then(|face| face.names().family())
            .unwrap_or("another font")
            .to_owned()
    }

    /// Counts `ch`, at `location`, as drawn with the missing-glyph shape because no font
    /// has it; the report gives one entry per script, at the place of its first.
    pub(crate) fn missing(&mut self, ch: char, location: &Location) {
        let script = ch.script().full_name();
        self.missing
            .entry(script)
            .or_insert_with(|| (location.clone(), BTreeSet::new()))
            .1
            .insert(ch);
    }

    /// Adds `message` to the report under `kind` once per layout run.
    pub(crate) fn report_once(&mut self, kind: ReportKind, location: &Location, message: String) {
        if self.reported.insert(message.clone()) {
            self.report.push(kind, location.clone(), message);
        }
    }

    /// The report: what happened while choosing fonts, then every substitution the
    /// resolver made.
    pub(crate) fn into_report(self) -> LayoutReport {
        let mut report = self.report;
        for (script, (location, chars)) in self.missing {
            let Some(&first) = chars.first() else {
                continue;
            };
            let count = chars.len();
            let characters = if count == 1 {
                "character"
            } else {
                "characters"
            };
            report.push(
                ReportKind::GlyphMissing,
                location,
                format!(
                    "no font has {count} {characters} of the {script} script, such as U+{:04X} \
                     '{}'; the missing-glyph shape is drawn",
                    u32::from(first),
                    first.escape_debug()
                ),
            );
        }
        for resolution in self.resolver.substitutions() {
            report.push(
                ReportKind::FontSubstituted,
                Location::default(),
                resolution.to_string(),
            );
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{book, minimal, with_family};

    /// A book of one font per family.
    fn families(names: &[&str]) -> FontBook {
        book(
            names
                .iter()
                .map(|name| with_family(minimal(), name))
                .collect(),
        )
    }

    /// The family of the face that `fonts` chooses for `family`.
    fn chosen(fonts: &mut Fonts<'_>, family: &str) -> String {
        let choice = fonts.choose(family, false, false);
        assert_eq!(choice, fonts.choose(family, false, false), "{family} again");
        let face = fonts.face(choice.face.expect("a face")).expect("the font");
        face.face().names().family().expect("a family").to_owned()
    }

    #[test]
    fn a_missing_font_is_replaced_by_what_the_document_says_of_it() {
        let book = families(&[
            "Liberation Sans",
            "Liberation Serif",
            "Liberation Mono",
            "Carlito",
        ]);
        let mut document = Document::default();
        let described = |name: &str, alternative: Option<&str>, design| {
            FontDescription::new(name)
                .with_alternative_name(alternative.map(Into::into))
                .with_design(design)
        };
        for font in [
            described("Helvetica Neue", None, FontDesign::Unknown),
            described("Public Sans", Some("Calibri"), FontDesign::Unknown),
            // The first description of a name counts.
            described("public sans", Some("Courier New"), FontDesign::Unknown),
            described("Unknown Sans", None, FontDesign::SansSerif),
            described("Unknown Serif", Some("Nowhere"), FontDesign::Serif),
            described("Unknown Mono", None, FontDesign::Monospace),
            described("Unknown Symbols", None, FontDesign::Symbol),
            // What is known of a name counts before the design, and before what is known
            // of the other name.
            described("Tahoma", Some("Georgia"), FontDesign::Serif),
            described("Some Corbel", Some("Corbel"), FontDesign::Serif),
            described("Georgia", None, FontDesign::SansSerif),
            described("Constantia", None, FontDesign::Monospace),
        ] {
            document.add_font(font);
        }
        let mut fonts = Fonts::for_document(&book, &document);
        for (family, expected) in [
            ("Helvetica Neue", "Liberation Serif"),
            ("PUBLIC SANS", "Carlito"),
            ("Unknown Sans", "Liberation Sans"),
            ("Unknown Serif", "Liberation Serif"),
            ("Unknown Mono", "Liberation Mono"),
            ("Unknown Symbols", "Liberation Sans"),
            ("Tahoma", "Liberation Sans"),
            ("Some Corbel", "Liberation Sans"),
            ("Georgia", "Liberation Serif"),
            ("Constantia", "Liberation Serif"),
            // Not in the table: Times New Roman, unless the font is a common one.
            ("Nameless", "Liberation Serif"),
            ("Verdana", "Liberation Sans"),
            ("Symbol", "Liberation Sans"),
            ("Wingdings 3", "Liberation Sans"),
            ("Arial", "Liberation Sans"),
        ] {
            assert_eq!(chosen(&mut fonts, family), expected, "{family}");
        }
    }

    #[test]
    fn a_choice_is_kept_for_each_style_of_a_family() {
        let book = families(&["Officewright Test"]);
        let mut fonts = Fonts::new(&book);
        for _ in 0..2 {
            for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                let choice = fonts.choose("Officewright Test", bold, italic);
                assert_eq!(
                    (choice.synthetic_bold, choice.synthetic_italic),
                    (bold, italic)
                );
            }
        }
    }
}
