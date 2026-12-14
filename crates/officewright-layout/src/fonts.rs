//! The fonts of a layout run: which face each family and style resolves to, the faces
//! loaded once each, and the faces that have a character the chosen one lacks.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use officewright_font::{
    FaceId, FontBook, FontRequest, FontResolver, GlyphId, Resolution, ResolutionKind,
};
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
    /// The face stands in for a font whose PDF Word writes with its typographic ascent
    /// (Carlito for Calibri), so its text is drawn with a PDF font that gives the face's
    /// own typographic ascent
    /// ([`Resolution::typographic_ascent`](officewright_font::Resolution::typographic_ascent)).
    pub(crate) typographic_ascent: bool,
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
    /// The families, as the document names them, whose requests led to a substitution,
    /// with the styles so requested ([`style_bit`]): the report gives the substitutions of
    /// these requests, so that a layout pass given up takes its own out of the report.
    substituted: HashMap<String, u8>,
    report: LayoutReport,
}

/// What the report of a layout run holds at a point, to go back to
/// ([`Fonts::rewind`]).
#[derive(Clone, Debug)]
pub(crate) struct ReportMark {
    fallbacks: HashSet<(String, String)>,
    missing: BTreeMap<&'static str, (Location, BTreeSet<char>)>,
    reported: HashSet<String>,
    substituted: HashMap<String, u8>,
    entries: usize,
}

/// The bit of a request's style, bold or not and italic or not, among the styles of a
/// family whose requests led to a substitution.
fn style_bit(bold: bool, italic: bool) -> u8 {
    1 << (u8::from(bold) * 2 + u8::from(italic))
}

/// Whether `substituted`, the families whose requests led to a substitution with their
/// styles, holds a request that led to `resolution`: one for its family without regard to
/// case, as the resolver compares requests, in its style.
fn requested(substituted: &HashMap<String, u8>, resolution: &Resolution) -> bool {
    let request = resolution.request();
    let family = request.family().trim().to_lowercase();
    let bit = style_bit(request.is_bold(), request.is_italic());
    substituted
        .iter()
        .any(|(name, styles)| styles & bit != 0 && name.trim().to_lowercase() == family)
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
            substituted: HashMap::new(),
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
        self.report.truncate(mark.entries);
    }

    /// The face for `family` in bold and italic, as the resolver chooses it.
    pub(crate) fn choose(&mut self, family: &str, bold: bool, italic: bool) -> Choice {
        let request = FontRequest::new(family).bold(bold).italic(italic);
        let resolution = self.resolver.resolve(&request);
        if resolution.is_substitution() {
            let styles = match self.substituted.get_mut(family) {
                Some(styles) => styles,
                None => self.substituted.entry(family.to_owned()).or_default(),
            };
            *styles |= style_bit(bold, italic);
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
            typographic_ascent: resolution.typographic_ascent(),
        }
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
        for resolution in self.resolver.substitutions() {
            if !requested(&self.substituted, resolution) {
                continue;
            }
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
    use crate::testing::{book, minimal};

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
}
