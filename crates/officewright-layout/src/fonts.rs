//! The fonts of a layout run: which face each family and style resolves to, the faces
//! loaded once each, and the faces that have a character the chosen one lacks.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use officewright_font::{FaceId, FontBook, FontRequest, FontResolver, GlyphId, ResolutionKind};
use unicode_script::UnicodeScript;

use crate::report::{LayoutReport, Location, ReportKind};
use crate::shape::ShapingFace;

/// The face a family and style resolve to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

/// The fonts of a layout run.
pub(crate) struct Fonts<'a> {
    resolver: FontResolver<'a>,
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
    /// The faces chosen to stand in for a font whose PDF Word writes with its typographic
    /// ascent (Carlito for Calibri), which the PDF gives theirs.
    typographic_ascent: HashSet<FaceId>,
}

impl<'a> Fonts<'a> {
    pub(crate) fn new(book: &'a FontBook) -> Self {
        Self {
            resolver: FontResolver::new(book),
            faces: HashMap::new(),
            covering: HashMap::new(),
            missing: BTreeMap::new(),
            fallbacks: HashSet::new(),
            reported: HashSet::new(),
            report: LayoutReport::default(),
            typographic_ascent: HashSet::new(),
        }
    }

    /// The face for `family` in bold and italic, as the resolver chooses it.
    pub(crate) fn choose(&mut self, family: &str, bold: bool, italic: bool) -> Choice {
        let request = FontRequest::new(family).bold(bold).italic(italic);
        let resolution = self.resolver.resolve(&request);
        if let (Some(face), true) = (resolution.face(), resolution.typographic_ascent()) {
            self.typographic_ascent.insert(face);
        }
        Choice {
            face: resolution.face(),
            synthetic_bold: resolution.synthetic_bold(),
            synthetic_italic: resolution.synthetic_italic(),
            // The family itself, or the font Windows takes for its name; a synthesized
            // style does not make it another font.
            installed: matches!(
                resolution.kind(),
                ResolutionKind::Exact | ResolutionKind::Alias
            ),
        }
    }

    /// Whether face `id` was chosen to stand in for a font whose PDF Word writes with its
    /// typographic ascent ([`Resolution::typographic_ascent`]), so that the PDF gives the
    /// face's own typographic ascent. A face also chosen as itself in the same document
    /// takes it there too: the PDF holds one font for each face.
    ///
    /// [`Resolution::typographic_ascent`]: officewright_font::Resolution::typographic_ascent
    #[cfg(feature = "pdf")]
    pub(crate) fn typographic_ascent(&self, id: FaceId) -> bool {
        self.typographic_ascent.contains(&id)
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
        let name = self
            .resolver
            .book()
            .face(fallback)
            .and_then(|face| face.names().family())
            .unwrap_or("another font")
            .to_owned();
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
