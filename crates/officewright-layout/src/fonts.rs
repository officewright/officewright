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

use crate::east_asian::Cell;
use crate::ir::{Document, FontDescription, FontDesign};
use crate::metrics::StandInLine;
use crate::report::{LayoutReport, Location, ReportEntry, ReportKind};
use crate::shape::ShapingFace;
use crate::symbol::{SymbolFont, is_symbol_family};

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
    /// The family is a symbol font, whose characters are codes: the installed font is one,
    /// or the one that is not installed is known to be one ([`Fonts::is_symbol`]).
    pub(crate) symbol: bool,
    /// The face stands in for a font whose PDF Word writes with its typographic ascent
    /// (Carlito for Calibri), so its text is drawn with a PDF font that gives the face's
    /// own typographic ascent
    /// ([`Resolution::typographic_ascent`](officewright_font::Resolution::typographic_ascent)).
    pub(crate) typographic_ascent: bool,
    /// The text is that of an East Asian font the layout lacks: on lines as `line_height` says
    /// where that font's are known, and on the common line of such fonts ([`Cell::line`])
    /// where they are not.
    pub(crate) cell: Option<Cell>,
    /// How high its lines are and where their baseline is, where the face stands in for a
    /// font whose line height is known
    /// ([`Resolution::line_height`](officewright_font::Resolution::line_height),
    /// [`Resolution::line_baseline`](officewright_font::Resolution::line_baseline)).
    pub(crate) line_height: Option<StandInLine>,
}

impl Choice {
    /// The face of `resolution`, on lines of its own height, as one of no symbol font.
    fn of(resolution: &Resolution) -> Self {
        Self {
            face: resolution.face(),
            synthetic_bold: resolution.synthetic_bold(),
            synthetic_italic: resolution.synthetic_italic(),
            installed: installed(resolution),
            symbol: false,
            typographic_ascent: resolution.typographic_ascent(),
            cell: None,
            line_height: None,
        }
    }

    /// This choice for text of the font of `asked`, which this one draws in `cell`: on the
    /// lines of that font where it is an East Asian one the layout lacks, and on the common
    /// line of such fonts where it is another, whose East Asian text Word draws in a font of
    /// its own choice. That a character the East Asian font lacks in Word is on that font's
    /// lines too is a hypothesis.
    pub(crate) fn in_cell(self, cell: Option<Cell>, asked: Self) -> Self {
        let line_height = match cell {
            None => self.line_height,
            Some(_) => asked.line_height.filter(|_| asked.cell.is_some()),
        };
        Self {
            cell,
            line_height,
            ..self
        }
    }

    /// Whether the text is on the common line of East Asian fonts ([`Cell::line`]).
    pub(crate) fn on_common_line(self) -> bool {
        self.cell.is_some() && self.line_height.is_none()
    }
}

/// The font of text in an EMF or WMF picture ([`Fonts::for_picture`]).
#[derive(Debug)]
pub(crate) struct PictureFont {
    request: FontRequest,
    pub(crate) choice: Choice,
    /// The font for the characters that one lacks, as [`Fonts::rest`] gives it.
    rest: Option<Choice>,
    /// Whether another font than the one asked for is chosen, or a made up style.
    substituted: bool,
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
    /// The fonts of the text in pictures, by family, bold and italic, and what the picture
    /// says of their design ([`for_picture`](Self::for_picture)).
    pictured: HashMap<(String, bool, bool, FontDesign), Arc<PictureFont>>,
    /// Every face loaded so far; `None` for one whose file could not be read.
    faces: HashMap<FaceId, Option<Arc<ShapingFace>>>,
    /// The faces that have a character, best first, by character, style and the first
    /// word of the requested family.
    covering: HashMap<(char, bool, bool, String), Vec<FaceId>>,
    /// The characters [`has_glyph`](Self::has_glyph) found, a bit for each, by face and
    /// block of 256 characters: a document asks for the same few again and again, and each
    /// answer reads the face's character map from the start (#799). Those it did not find
    /// are not kept, so that a glyph the PDF cannot embed is reported wherever it is met.
    found: HashMap<(FaceId, u32), [u64; 4]>,
    /// How many times [`has_glyph`](Self::has_glyph) asked a face, for its tests.
    #[cfg(test)]
    lookups: usize,
    /// The families and the fallbacks reported for them.
    fallbacks: HashSet<(String, String)>,
    /// The characters no font has, by script, with the place of the first.
    missing: BTreeMap<&'static str, (Location, BTreeSet<char>)>,
    /// What is reported once per layout run.
    reported: HashSet<String>,
    /// Whether what is reported by its message is left out ([`Fonts::mute`]).
    muted: bool,
    /// What was reported while muted since [`Fonts::keep_unsaid`], if it is kept.
    unsaid: Option<Entries>,
    /// The families, as the document names them, whose requests led to a substitution,
    /// with the styles so requested ([`style_bit`]): the report gives the substitutions of
    /// these requests, so that a layout pass given up takes its own out of the report.
    substituted: HashMap<String, u8>,
    /// The families, with their styles alike, whose East Asian text is on the common line of
    /// East Asian fonts ([`east_asian_line`](Self::east_asian_line)).
    east_asian_lines: HashMap<String, u8>,
    report: LayoutReport,
}

/// What laying something out reported while the report was muted, if anything
/// ([`Fonts::keep_unsaid`]).
pub(crate) type Unsaid = Option<Box<Entries>>;

/// Entries of a report, by what each is reported once for.
type Entries = BTreeMap<String, ReportEntry>;

/// What the report of a layout run holds at a point, to go back to
/// ([`Fonts::rewind`]).
#[derive(Clone, Debug)]
pub(crate) struct ReportMark {
    fallbacks: HashSet<(String, String)>,
    missing: BTreeMap<&'static str, (Location, BTreeSet<char>)>,
    reported: HashSet<String>,
    substituted: HashMap<String, u8>,
    east_asian_lines: HashMap<String, u8>,
    entries: usize,
}

/// The bit of a request's style, bold or not and italic or not, among the styles of a
/// family whose requests led to a substitution.
fn style_bit(bold: bool, italic: bool) -> u8 {
    1 << (u8::from(bold) * 2 + u8::from(italic))
}

/// Adds the style to those of `family` among `families`.
fn note(families: &mut HashMap<String, u8>, family: &str, bold: bool, italic: bool) {
    let styles = match families.get_mut(family) {
        Some(styles) => styles,
        None => families.entry(family.to_owned()).or_default(),
    };
    *styles |= style_bit(bold, italic);
}

/// `substituted`, families with their styles, such as those whose requests led to a
/// substitution, by their names without regard to case, as the resolver compares requests.
fn by_family(substituted: &HashMap<String, u8>) -> HashMap<String, u8> {
    let mut families = HashMap::with_capacity(substituted.len());
    for (name, styles) in substituted {
        *families.entry(name.trim().to_lowercase()).or_default() |= styles;
    }
    families
}

/// Whether `families` ([`by_family`]) holds a request that led to `resolution`: one for
/// its family in its style.
fn requested(families: &HashMap<String, u8>, resolution: &Resolution) -> bool {
    let request = resolution.request();
    let family = request.family().trim().to_lowercase();
    let bit = style_bit(request.is_bold(), request.is_italic());
    families
        .get(&family)
        .is_some_and(|styles| styles & bit != 0)
}

/// `request` for a font whose design is known, where neither of its names tells it.
fn by_design(request: FontRequest, design: FontDesign) -> FontRequest {
    match design {
        FontDesign::Unknown => request,
        FontDesign::Serif => request.generic_if_unknown(GenericFamily::Serif),
        FontDesign::SansSerif | FontDesign::Symbol => {
            request.generic_if_unknown(GenericFamily::SansSerif)
        }
        FontDesign::Monospace => request.generic_if_unknown(GenericFamily::Monospace),
    }
}

/// Whether `resolution` is the family itself, or the font Windows takes for its name; a
/// synthesized style does not make it another font.
fn installed(resolution: &Resolution) -> bool {
    matches!(
        resolution.kind(),
        ResolutionKind::Exact | ResolutionKind::Alias
    )
}

/// Whether `resolution` is for an East Asian font, as the font table `described` says, that is
/// not there and whose lines are not known: its text has the common line of such fonts
/// ([`Cell::line`]), which the report then names.
///
/// A font is there when the book has one of its name, a variable font with a named instance
/// of that name, or its metric-compatible twin, and so is one whose other name in the font
/// table leads to a font: the text has the lines of that font. That it has them also where
/// the name is the typographic, full or PostScript name of a font, by which Word does not
/// find it, is a hypothesis. Nor does a font whose lines were measured have the common one.
/// What the table says of the font does not count in all these cases: other programs give
/// wrong character sets for common fonts too, such as the Japanese one for Liberation Serif.
fn missing_east_asian(
    described: &HashMap<String, FontDescription>,
    resolution: &Resolution,
) -> bool {
    let family = resolution.request().family().trim().to_lowercase();
    let lacking = matches!(
        resolution.kind(),
        ResolutionKind::Fallback | ResolutionKind::Missing
    );
    lacking
        && resolution.alternative().is_none()
        && resolution.line_height().is_none()
        && described
            .get(&family)
            .is_some_and(FontDescription::east_asian)
}

impl<'a> Fonts<'a> {
    pub(crate) fn new(book: &'a FontBook) -> Self {
        Self {
            resolver: FontResolver::new(book),
            described: HashMap::new(),
            choices: HashMap::new(),
            rests: HashMap::new(),
            pictured: HashMap::new(),
            faces: HashMap::new(),
            covering: HashMap::new(),
            found: HashMap::new(),
            #[cfg(test)]
            lookups: 0,
            missing: BTreeMap::new(),
            fallbacks: HashSet::new(),
            reported: HashSet::new(),
            muted: false,
            unsaid: None,
            substituted: HashMap::new(),
            east_asian_lines: HashMap::new(),
            report: LayoutReport::default(),
        }
    }

    /// What the report holds now, to go back to with [`rewind`](Self::rewind).
    pub(crate) fn mark(&self) -> ReportMark {
        ReportMark {
            fallbacks: self.fallbacks.clone(),
            missing: self.missing.clone(),
            reported: self.reported.clone(),
            substituted: self.substituted.clone(),
            east_asian_lines: self.east_asian_lines.clone(),
            entries: self.report.len(),
        }
    }

    /// Takes out of the report what was reported since `mark`, so that a layout pass whose
    /// pages are dropped leaves nothing in it (#607). Only the report goes back: the faces
    /// loaded and the fonts resolved stay, and what is reported again after this is
    /// reported anew.
    pub(crate) fn rewind(&mut self, mark: &ReportMark) {
        self.fallbacks.clone_from(&mark.fallbacks);
        self.missing.clone_from(&mark.missing);
        self.reported.clone_from(&mark.reported);
        self.substituted.clone_from(&mark.substituted);
        self.east_asian_lines.clone_from(&mark.east_asian_lines);
        self.report.truncate(mark.entries);
        // Chosen again, a substitute is recorded again.
        self.choices.clear();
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
        let request = by_design(request, font.design());
        match font.alternative_name() {
            Some(name) => request.alternative(name),
            None => request,
        }
    }

    fn resolve(&mut self, family: &str, bold: bool, italic: bool) -> Choice {
        let request = self.request(family, bold, italic);
        let resolution = self.resolver.resolve(&request).clone();
        if resolution.is_substitution() {
            note(&mut self.substituted, family, bold, italic);
        }
        self.chosen(family, &resolution)
    }

    /// The font for text in `family` of a picture that says of its design `design`, which
    /// counts where the document's font table does not list the family. It is not the choice
    /// for the document's own text ([`choose`](Self::choose)), which knows no such design, and
    /// it is not in the report until [`report_picture_font`](Self::report_picture_font).
    pub(crate) fn for_picture(
        &mut self,
        family: &str,
        bold: bool,
        italic: bool,
        design: FontDesign,
    ) -> Arc<PictureFont> {
        let key = (family.to_owned(), bold, italic, design);
        if let Some(font) = self.pictured.get(&key) {
            return Arc::clone(font);
        }
        let mut request = self.request(family, bold, italic);
        let listed = self.described.contains_key(&family.trim().to_lowercase());
        if !listed && SymbolFont::of(family).is_none() {
            request = by_design(request, design);
        }
        let book = self.resolver.book();
        let resolution = book.resolve(&request);
        let rest = book.resolve(&request.clone().character_fallback(false));
        let choice = self.chosen(family, &resolution);
        let font = Arc::new(PictureFont {
            choice,
            rest: (rest.face() != choice.face).then(|| Choice::of(&rest)),
            substituted: resolution.is_substitution(),
            request,
        });
        self.pictured.insert(key, Arc::clone(&font));
        font
    }

    /// Reports that `font` stands in for the one its picture asks for, where it does.
    pub(crate) fn report_picture_font(&mut self, font: &PictureFont) {
        if font.substituted {
            let request = &font.request;
            self.resolver.resolve(request);
            let (bold, italic) = (request.is_bold(), request.is_italic());
            note(&mut self.substituted, request.family(), bold, italic);
        }
    }

    /// The face that draws `ch` of text in `font` of a picture, as for the document's own text
    /// ([`drawing`](Self::drawing)), and any other that has it where that is none.
    pub(crate) fn drawing_picture(&mut self, ch: char, font: &PictureFont) -> Option<Choice> {
        let request = &font.request;
        let rest = |_: &mut Self| font.rest;
        self.drawing_by(ch, font.choice, rest).or_else(|| {
            let (bold, italic) = (request.is_bold(), request.is_italic());
            self.covering(ch, request.family(), bold, italic)
        })
    }

    /// The choice for `family` that `resolution` makes.
    fn chosen(&mut self, family: &str, resolution: &Resolution) -> Choice {
        let line_height = resolution.line_height().and_then(|height| {
            let face = resolution.face().and_then(|face| self.face(face));
            let face = face.as_ref().map(|shaping| shaping.face());
            StandInLine::new(face, height, resolution.line_baseline())
        });
        // The font of the document's other name for the family, or a substitute for that.
        let by_other_name = resolution.alternative().is_some();
        let choice = Choice {
            cell: (missing_east_asian(&self.described, resolution)
                || resolution.line_is_east_asian())
            .then_some(Cell::Drawn),
            line_height,
            ..Choice::of(resolution)
        };
        let symbol = match choice.face {
            Some(face) if choice.installed || (by_other_name && !is_symbol_family(family)) => self
                .face(face)
                .is_some_and(|shaping| shaping.face().is_symbol()),
            _ => self.is_symbol(family),
        };
        Choice { symbol, ..choice }
    }

    /// Whether a family that is not installed is known to be a symbol font, by its name or by
    /// the other name the document's font table gives it. The character set the table gives
    /// ([`FontDesign::Symbol`]) does not tell: tables give the one of symbols to common text
    /// fonts too, as LibreOffice does for a font whose first text is a `w:sym`. Word draws a font
    /// it does not know in Wingdings when the table gives it that character set and the symbol
    /// bit of `w:sig` (`E-missing-fonts`, case 62), which this does not follow yet (#906).
    fn is_symbol(&self, family: &str) -> bool {
        let described = self.described.get(&family.trim().to_lowercase());
        let other_name = described.and_then(FontDescription::alternative_name);
        is_symbol_family(family) || other_name.is_some_and(is_symbol_family)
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
        self.drawing_by(ch, chosen, |fonts| fonts.rest(family, bold, italic))
    }

    /// [`drawing`](Self::drawing), with the font that `rest` gives for what `chosen` lacks.
    fn drawing_by(
        &mut self,
        ch: char,
        chosen: Choice,
        rest: impl FnOnce(&mut Self) -> Option<Choice>,
    ) -> Option<Choice> {
        let mut has = |choice: &Choice, ch| choice.face.is_some_and(|id| self.has_glyph(id, ch));
        let has_it = has(&chosen, ch);
        if has_it && (ch.script() != Script::Greek || has(&chosen, 'α')) {
            return Some(chosen);
        }
        rest(self)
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
        self.glyph_for(id, ch, true)
    }

    /// As [`has_glyph`](Self::has_glyph), but a glyph that cannot be embedded is not
    /// reported: for a character that is left out where the face cannot give it, with no
    /// other font or missing-glyph shape in its place.
    pub(crate) fn has_glyph_to_add(&mut self, id: FaceId, ch: char) -> bool {
        self.glyph_for(id, ch, false)
    }

    /// Whether face `id` has a glyph for `ch` that the PDF can embed
    /// ([`has_glyph`](Self::has_glyph)); `report` whether one that it cannot is reported.
    fn glyph_for(&mut self, id: FaceId, ch: char, report: bool) -> bool {
        let code = u32::from(ch);
        let block = (id, code >> 8);
        // The word of the block's 256 bits and the bit in it.
        let (word, bit) = (((code >> 6) & 3) as usize, 1u64 << (code & 63));
        let found = self.found.get(&block).and_then(|bits| bits.get(word));
        if found.is_some_and(|bits| bits & bit != 0) {
            return true;
        }
        #[cfg(test)]
        {
            self.lookups += 1;
        }
        let Some(face) = self.face(id) else {
            return false;
        };
        let Some(glyph) = face.face().glyph_id(ch) else {
            return false;
        };
        let has = if report {
            self.embeddable(id, &face, glyph)
        } else {
            face.face().check_subset_glyph(glyph).is_ok()
        };
        if has {
            if let Some(bits) = self.found.entry(block).or_default().get_mut(word) {
                *bits |= bit;
            }
        }
        has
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
            symbol: false,
            typographic_ascent: false,
            cell: None,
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

    /// Reports that the symbols of `family`, a symbol font that is not installed, are drawn in
    /// other fonts by what they stand for ([`SymbolFont::unicode`]).
    pub(crate) fn report_symbols(&mut self, family: &str, location: &Location) {
        let message = format!(
            "\"{family}\" is not installed: its symbols are drawn as the Unicode characters they \
             stand for"
        );
        self.report_once(ReportKind::FontSubstituted, location, message);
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

    /// Takes note that East Asian text in `family`, which the font chosen for it lacks, is on
    /// the common line of East Asian fonts ([`Cell::line`]): the entry of the family's
    /// substitution says so.
    pub(crate) fn east_asian_line(&mut self, family: &str, bold: bool, italic: bool) {
        note(&mut self.east_asian_lines, family, bold, italic);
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

    /// Leaves out of the report, until called without `muted`, what
    /// [`report_once`](Self::report_once) and [`report_once_at`](Self::report_once_at) are
    /// given: of text laid out only to try how it fits.
    pub(crate) fn mute(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// Starts keeping what is reported while muted, for a layout that may be made in a try
    /// and used after it, until [`unsaid`](Self::unsaid) is given what this returns.
    pub(crate) fn keep_unsaid(&mut self) -> Option<Entries> {
        self.unsaid.replace(Entries::new())
    }

    /// What was reported while muted since [`keep_unsaid`](Self::keep_unsaid) returned
    /// `around`: to [`say`](Self::say) where what was laid out is used.
    pub(crate) fn unsaid(&mut self, around: Option<Entries>) -> Unsaid {
        let unsaid = std::mem::replace(&mut self.unsaid, around)?;
        if let Some(around) = &mut self.unsaid {
            around.extend(unsaid.clone());
        }
        (!unsaid.is_empty()).then(|| Box::new(unsaid))
    }

    /// Reports what a layout that is used reported while muted.
    pub(crate) fn say(&mut self, unsaid: &Unsaid) {
        for (once, entry) in unsaid.iter().flat_map(|unsaid| unsaid.iter()) {
            let message = entry.message().to_owned();
            self.report_by(once.clone(), (entry.kind(), entry.location(), message));
        }
    }

    /// Adds `message` to the report under `kind` once per layout run.
    pub(crate) fn report_once(&mut self, kind: ReportKind, location: &Location, message: String) {
        self.report_by(message.clone(), (kind, location, message));
    }

    /// Adds `message` to the report under `kind` once per layout run for each `location`.
    pub(crate) fn report_once_at(
        &mut self,
        kind: ReportKind,
        location: &Location,
        message: String,
    ) {
        let once = format!("{location}: {message}");
        self.report_by(once, (kind, location, message));
    }

    /// Adds `message` to the report under `kind`, at `location`, once per layout run for each
    /// `once`.
    fn report_by(
        &mut self,
        once: String,
        (kind, location, message): (ReportKind, &Location, String),
    ) {
        if self.reported.contains(&once) {
            return;
        }
        if !self.muted {
            self.reported.insert(once);
            self.report.push(kind, location.clone(), message);
        } else if let Some(unsaid) = &mut self.unsaid {
            let entry = || ReportEntry::new(kind, location.clone(), message);
            unsaid.entry(once).or_insert_with(entry);
        }
    }

    /// The report: what happened while choosing fonts, then every substitution the
    /// resolver made for the requests the report keeps.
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
        // Once, not for each substitution: a document can name thousands of fonts.
        let families = by_family(&self.substituted);
        let east_asian_lines = by_family(&self.east_asian_lines);
        for resolution in self.resolver.substitutions() {
            if !requested(&families, resolution) {
                continue;
            }
            let mut message = resolution.to_string();
            // All the text of a font known to be East Asian, else the East Asian text alone.
            if missing_east_asian(&self.described, resolution) {
                message.push_str(", ");
                message.push_str(Cell::LINE_REPORTED);
            } else if !installed(resolution) && requested(&east_asian_lines, resolution) {
                message.push_str(", East Asian text ");
                message.push_str(Cell::LINE_REPORTED);
            }
            report.push(ReportKind::FontSubstituted, Location::default(), message);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{book, minimal, renamed, with_family};

    /// The messages of `fonts`' report.
    fn messages(fonts: Fonts<'_>) -> Vec<String> {
        fonts
            .into_report()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    }

    #[test]
    fn rewinding_takes_out_of_the_report_what_was_reported_since_the_mark() {
        // Issue #607: a layout pass whose pages are dropped leaves nothing in the report.
        // Before the mark: a family the book lacks, a message, a character no font has;
        // after it, another family, the first in bold, another message, characters of
        // another script and of the first, and a fallback.
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let place = Location::default();
        let test = fonts.choose("Officewright Test", false, false).face;
        let test = test.expect("the test font");
        let unsupported = ReportKind::FeatureUnsupported;
        fonts.choose("Before", false, false);
        fonts.report_once(unsupported, &place, "before".to_owned());
        fonts.missing('\u{4E00}', &place);
        let mark = fonts.mark();
        fonts.choose("After", false, false);
        fonts.choose("Before", true, false);
        fonts.report_once(unsupported, &place, "after".to_owned());
        fonts.missing('1', &place);
        fonts.missing('\u{4E01}', &place);
        fonts.report_fallback("Before", test, 'Z', &place);
        fonts.rewind(&mark);
        // After it, what was reported before the mark is not reported again, and what was
        // reported since is reported anew when it happens again: a message, a fallback, and
        // a family resolved since the mark.
        fonts.report_once(unsupported, &place, "before".to_owned());
        fonts.report_once(unsupported, &place, "after".to_owned());
        fonts.report_fallback("Before", test, 'Z', &place);
        fonts.choose("After", false, false);
        let messages = messages(fonts);
        assert_eq!(messages.len(), 6, "{messages:?}");
        assert_eq!(messages[..2], ["before", "after"]);
        assert!(
            messages[2].starts_with("\"Before\" has no glyph for some characters, such as U+005A"),
            "{messages:?}"
        );
        assert!(
            messages[3].starts_with("no font has 1 character of the Han script"),
            "{messages:?}"
        );
        assert!(messages[4].starts_with("\"Before\" → "), "{messages:?}");
        assert!(messages[5].starts_with("\"After\" → "), "{messages:?}");
    }

    #[test]
    fn a_substitute_chosen_again_after_a_rewind_is_reported() {
        // The choices are kept, but the report's going back forgets them: a family
        // the book lacks, chosen just before that and again after it, is in the report.
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mark = fonts.mark();
        fonts.choose("After", false, false);
        fonts.rewind(&mark);
        fonts.choose("After", false, false);
        let messages = messages(fonts);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].starts_with("\"After\" → "), "{messages:?}");
    }

    #[test]
    fn rewinding_forgets_the_lines_noted_since_the_mark() {
        // A pass whose pages are dropped may have laid out East Asian text that no page of
        // the next shows; the text of the font itself is on those of both.
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        fonts.choose("Before", false, false);
        fonts.east_asian_line("Before", false, false);
        let mark = fonts.mark();
        fonts.choose("After", false, false);
        fonts.east_asian_line("After", false, false);
        fonts.rewind(&mark);
        fonts.choose("After", false, false);
        let on_common_lines: Vec<bool> = messages(fonts)
            .iter()
            .map(|message| message.contains("East Asian text on lines"))
            .collect();
        assert_eq!(on_common_lines, [true, false]);
    }

    #[test]
    fn the_substitutions_of_many_fonts_are_reported_in_time_in_proportion_to_them() {
        // A document can name thousands of fonts that are not installed. Telling which
        // substitutions to report takes each family once, not once for each substitution:
        // 400 substitutions among 100,000 families, which took 40 million comparisons.
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        for n in 0..400 {
            fonts.choose(&format!("Missing {n}"), false, false);
        }
        for n in 0..100_000 {
            fonts.substituted.insert(format!("Other {n}"), 1);
        }
        let started = std::time::Instant::now();
        let report = fonts.into_report();
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs_f64() < 2.0, "{elapsed:?}");
        let substituted = report
            .iter()
            .filter(|entry| entry.kind() == ReportKind::FontSubstituted)
            .count();
        assert_eq!(substituted, 400);
    }

    #[test]
    fn a_substitution_is_reported_when_its_family_is_asked_for_in_another_case() {
        // The resolver compares requests without regard to case, and keeps the first
        // spelling; the report goes back over that one, and another asks again.
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        let mark = fonts.mark();
        fonts.choose("Gone Font", false, false);
        fonts.rewind(&mark);
        fonts.choose(" GONE FONT ", false, false);
        let substituted = messages(fonts)
            .iter()
            .filter(|message| message.contains("Gone Font"))
            .count();
        assert_eq!(substituted, 1);
    }

    #[test]
    fn a_family_asked_for_in_two_spellings_and_styles_has_both_substitutions_reported() {
        let book = book(vec![minimal()]);
        let mut fonts = Fonts::new(&book);
        fonts.choose("Gone Font", true, false);
        fonts.choose("GONE FONT", false, false);
        let substituted = messages(fonts)
            .iter()
            .filter(|message| message.to_lowercase().contains("gone font"))
            .count();
        assert_eq!(substituted, 2);
    }

    #[test]
    fn a_face_is_asked_once_for_a_character_it_has() {
        // Issue #799: a document asks for the same characters again and again. The test
        // font has a space and "A", not "B", nor the characters whose codes share the low
        // byte or the low six bits of "A".
        let book = book(vec![minimal(), renamed(minimal(), "Officewright Else")]);
        let mut fonts = Fonts::new(&book);
        let id = fonts.choose("Officewright Test", false, false).face;
        let id = id.expect("the test font");
        for _ in 0..3 {
            assert!(fonts.has_glyph(id, 'A'));
        }
        assert_eq!(fonts.lookups, 1);
        assert!(fonts.has_glyph(id, ' '));
        assert_eq!(fonts.lookups, 2);
        for lacking in ['B', '\u{1}', '\u{81}', '\u{141}', '\u{10041}'] {
            assert!(!fonts.has_glyph(id, lacking), "{lacking:?}");
        }
        // Each face is asked for itself.
        let other = fonts.choose("Officewright Else", false, false).face;
        let other = other.expect("the other font");
        assert_ne!(id, other);
        let before = fonts.lookups;
        assert!(fonts.has_glyph(other, 'A'));
        assert_eq!(fonts.lookups, before + 1);
    }

    #[test]
    fn a_family_asked_for_after_another_or_in_another_style_gets_its_own_answer() {
        let book = book(vec![minimal(), renamed(minimal(), "Officewright Else")]);
        let mut fonts = Fonts::new(&book);
        let test = fonts.choose("Officewright Test", false, false);
        let other = fonts.choose("Officewright Else", false, false);
        assert_ne!(test.face, other.face);
        assert_eq!(fonts.choose("Officewright Else", false, false), other);
        assert_eq!(fonts.choose("Officewright Test", false, false), test);
        let bold = fonts.choose("Officewright Test", true, false);
        assert!(bold.synthetic_bold && !bold.synthetic_italic);
        let italic = fonts.choose("Officewright Test", false, true);
        assert!(italic.synthetic_italic && !italic.synthetic_bold);
    }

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
    fn text_keeps_its_measured_lines_where_the_file_of_the_stand_in_cannot_be_read() {
        let book = families(&["Liberation Sans", "Liberation Serif"]);
        let mut fonts = Fonts::new(&book);
        for (id, _) in book.faces() {
            fonts.faces.insert(id, None);
        }
        for family in ["Malgun Gothic", "Georgia"] {
            let choice = fonts.choose(family, false, false);
            assert!(choice.line_height.is_some(), "{family}: {choice:?}");
            assert!(!choice.on_common_line(), "{family}: {choice:?}");
        }
    }

    #[test]
    fn the_report_names_the_fonts_whose_line_a_missing_east_asian_font_has() {
        let book = families(&["Liberation Sans", "Liberation Serif", "Installed Song"]);
        let mut document = Document::default();
        let east_asian = |name: &str| FontDescription::new(name).with_east_asian(true);
        for font in [
            east_asian("SimHei"),
            east_asian("SimSun"),
            east_asian("Georgia"),
            east_asian("Times New Roman"),
            east_asian("Absent Ming").with_alternative_name(Some("Installed Song".into())),
            east_asian("Installed Song"),
            east_asian("InstalledSong"),
            FontDescription::new("Absent Sans"),
        ] {
            document.add_font(font);
        }
        let mut fonts = Fonts::for_document(&book, &document);
        fonts.choose("SimHei", false, false);
        fonts.choose("SimSun", true, false);
        // A font with lines of its own, one whose twin is there, one that is there, by its
        // PostScript name too, one that is there by the document's other name for it, and one
        // that is not East Asian.
        for family in [
            "Georgia",
            "Times New Roman",
            "Installed Song",
            "InstalledSong",
            "Absent Ming",
            "Absent Sans",
        ] {
            fonts.choose(family, false, false);
        }
        // In the report for its missing bold face.
        fonts.choose("Installed Song", true, false);
        assert_eq!(
            messages(fonts),
            [
                "\"SimHei\" → \"Liberation Serif\" (fallback; not installed), on lines as high as \
                 those of \"SimSun\" and \"MS Gothic\", with the same baseline",
                "\"SimSun\" bold → \"Liberation Serif\" (fallback; not installed) with synthetic \
                 bold, on lines as high as those of \"SimSun\" and \"MS Gothic\", with the same \
                 baseline",
                "\"Georgia\" → \"Liberation Serif\" (fallback; metric-compatible substitute \
                 \"Gelasio\" is not installed), \
                 the text it draws on lines as high as those of \"Georgia\", with the same \
                 baseline",
                "\"Times New Roman\" → \"Liberation Serif\" (metric-compatible substitute)",
                "\"InstalledSong\" → \"Installed Song\" (no family of that name; matched by \
                 PostScript name)",
                "\"Absent Ming\" → \"Installed Song\" (fallback; the document gives \
                 \"Installed Song\" as the font's other name)",
                "\"Absent Sans\" → \"Liberation Serif\" (fallback; not installed)",
                "\"Installed Song\" bold → \"Installed Song\" with synthetic bold",
            ]
        );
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
