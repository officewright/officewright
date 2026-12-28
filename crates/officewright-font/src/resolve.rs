use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use crate::book::{FaceId, FaceInfo, FontBook, FontOrigin, name_key};

/// A generic kind of typeface, used to pick a fallback when neither the requested
/// family nor a substitute for it is available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GenericFamily {
    /// Proportional, without serifs, like Arial.
    #[default]
    SansSerif,
    /// Proportional, with serifs, like Times New Roman.
    Serif,
    /// Fixed pitch, like Courier New.
    Monospace,
}

/// The font a document asks for: a family name as the document stores it, and the
/// style of the text.
///
/// ```
/// use officewright_font::{FontRequest, GenericFamily};
///
/// let request = FontRequest::new("Calibri").bold(true).generic(GenericFamily::SansSerif);
/// assert_eq!(request.family(), "Calibri");
/// assert!(request.is_bold());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontRequest {
    family: String,
    bold: bool,
    italic: bool,
    generic: Option<GenericFamily>,
    alternative: Option<String>,
    unknown_generic: GenericFamily,
    character_fallback: bool,
}

impl FontRequest {
    /// A request for the regular style of a family.
    pub fn new(family: impl Into<String>) -> Self {
        Self {
            family: family.into(),
            bold: false,
            italic: false,
            generic: None,
            alternative: None,
            unknown_generic: GenericFamily::default(),
            character_fallback: false,
        }
    }

    /// Asks for bold text.
    pub fn bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }

    /// Asks for italic text.
    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = italic;
        self
    }

    /// Says what kind of typeface the family is, for choosing a fallback. Without it,
    /// the fallback is of the family's own kind when that is known (a font with a
    /// substitute, or a common font of Windows and Office), else of that of its
    /// [other name](Self::alternative), and otherwise of the kind
    /// [`generic_if_unknown`](Self::generic_if_unknown) gives.
    pub fn generic(mut self, generic: GenericFamily) -> Self {
        self.generic = Some(generic);
        self
    }

    /// Says what kind of typeface to fall back to when neither [`generic`](Self::generic)
    /// nor the family's name or its other name tells its kind: sans-serif unless this says
    /// otherwise. Word shows a font it knows nothing about in Times New Roman, a serif one.
    pub fn generic_if_unknown(mut self, generic: GenericFamily) -> Self {
        self.unknown_generic = generic;
        self
    }

    /// Gives another name of the family, as a document's font table does (`w:altName` of
    /// WordprocessingML): when neither the family nor a substitute for it is available,
    /// the font of this name is used, or a substitute for that one, before a fallback.
    ///
    /// ```
    /// use officewright_font::{FontBook, FontRequest};
    ///
    /// let mut book = FontBook::new();
    /// book.add_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data"))?;
    /// let request = FontRequest::new("Unknown Sans").alternative("Officewright Test");
    /// let resolution = book.resolve(&request);
    /// assert_eq!(resolution.family(), Some("Officewright Test"));
    /// assert_eq!(resolution.alternative(), Some("Officewright Test"));
    /// # Ok::<(), officewright_font::Error>(())
    /// ```
    pub fn alternative(mut self, family: impl Into<String>) -> Self {
        self.alternative = Some(family.into());
        self
    }

    /// Says that the caller lays text out character by character: it draws the characters
    /// the chosen face lacks in other fonts, and sets lines of the height
    /// [`Resolution::line_height`] gives, with the baseline of
    /// [`Resolution::line_baseline`]. `false` unless this says otherwise.
    ///
    /// Only for such a caller does a font stand in that has the advance widths of the
    /// requested one but not all its characters, nor its line height: Gelasio for Georgia,
    /// which has no Cyrillic letters and few Greek ones. A caller that sets all its text in
    /// the one face it gets, as `officewright_pdf::Font::resolve` does, gets a font for
    /// Georgia that has those letters too. The characters the face lacks are best drawn in
    /// the font the same request leads to without this.
    ///
    /// ```
    /// use officewright_font::FontRequest;
    ///
    /// let request = FontRequest::new("Georgia");
    /// assert!(!request.has_character_fallback());
    /// assert!(request.character_fallback(true).has_character_fallback());
    /// ```
    pub fn character_fallback(mut self, fallback: bool) -> Self {
        self.character_fallback = fallback;
        self
    }

    /// The requested family.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Whether bold text is requested.
    pub fn is_bold(&self) -> bool {
        self.bold
    }

    /// Whether italic text is requested.
    pub fn is_italic(&self) -> bool {
        self.italic
    }

    /// The generic family, if one was given.
    pub fn generic_family(&self) -> Option<GenericFamily> {
        self.generic
    }

    /// The other name of the family, if one was given.
    pub fn alternative_family(&self) -> Option<&str> {
        self.alternative.as_deref()
    }

    /// Whether the caller draws the characters a face lacks in other fonts
    /// ([`character_fallback`](Self::character_fallback)).
    pub fn has_character_fallback(&self) -> bool {
        self.character_fallback
    }

    /// The request as it is compared: family names without regard to case.
    fn key(&self) -> RequestKey {
        RequestKey {
            family: name_key(&self.family),
            bold: self.bold,
            italic: self.italic,
            generic: self.generic,
            alternative: self.alternative.as_deref().map(name_key),
            unknown_generic: self.unknown_generic,
            character_fallback: self.character_fallback,
        }
    }
}

/// What two requests have in common that are answered alike.
#[derive(Debug, PartialEq, Eq, Hash)]
struct RequestKey {
    family: String,
    bold: bool,
    italic: bool,
    generic: Option<GenericFamily>,
    alternative: Option<String>,
    unknown_generic: GenericFamily,
    character_fallback: bool,
}

/// What the report says of a [`Resolution`].
#[derive(Debug, PartialEq, Eq, Hash)]
struct Outcome {
    family: String,
    bold: bool,
    italic: bool,
    face: Option<FaceId>,
    kind: ResolutionKind,
    synthetic_bold: bool,
    synthetic_italic: bool,
    unrequested_bold: bool,
    line_height: Option<&'static MeasuredLine>,
}

/// How a [`FontRequest`] was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResolutionKind {
    /// A face has the requested family name (name ID 1, the name Word uses).
    Exact,
    /// Windows maps the requested name to another family that is available, for
    /// example "Times New Roman CYR" to Times New Roman. Word shows the same font, so
    /// this is not a substitution.
    Alias,
    /// No face has the requested family name, but one has it as its typographic family,
    /// full name or PostScript name: for example only "Open Sans SemiBold" is installed
    /// when "Open Sans" is asked for. Word does not find fonts by these names, so the
    /// output may differ.
    OtherName,
    /// The requested name is a named instance of an installed variable font, such as
    /// "Bahnschrift SemiBold". Only the default instance can be used yet, so the weight
    /// or width differs.
    VariableInstance,
    /// The requested family is not available; a font with the same advance widths
    /// replaces it, so text lays out the same. Where that font lacks characters of the
    /// requested one, which only a request with a
    /// [character fallback](FontRequest::character_fallback) gets, this holds for the
    /// characters it has.
    MetricCompatible,
    /// Neither the requested family nor a metric-compatible substitute is available; a
    /// font of similar design (Caladea for Cambria), the font of the request's
    /// [alternative name](FontRequest::alternative) or a common font of the same generic
    /// family replaces it, and text lays out differently.
    Fallback,
    /// No font could be found at all.
    Missing,
}

/// What a substitute has in common with the family it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Likeness {
    /// The same advance widths and line height: [`METRIC_COMPATIBLE`], and [`SAME_WIDTHS`]
    /// with a line height given.
    Metrics,
    /// A similar design with other metrics: [`SIMILAR_DESIGNS`].
    Design,
}

/// A free font that would have been used for a family had it been installed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Uninstalled {
    name: &'static str,
    likeness: Likeness,
    /// It stands for the font of the request's [alternative name](FontRequest::alternative),
    /// not for the family.
    of_alternative: bool,
}

/// Which name of a face matched, for [`ResolutionKind::OtherName`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OtherName {
    Typographic,
    Full,
    PostScript,
}

/// The face chosen for a [`FontRequest`], and how it was chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    request: FontRequest,
    face: Option<FaceId>,
    family: Option<String>,
    kind: ResolutionKind,
    other_name: Option<OtherName>,
    instance: Option<String>,
    uninstalled_substitute: Option<Uninstalled>,
    similar_design: bool,
    by_alternative: bool,
    synthetic_bold: bool,
    synthetic_italic: bool,
    unrequested_bold: bool,
    typographic_ascent: bool,
    /// The lines the face takes: those of the family it stands in for.
    line_height: Option<&'static MeasuredLine>,
}

impl Resolution {
    /// `face` chosen for `request` as `kind` says, with the styles it lacks.
    fn new(request: &FontRequest, face: Option<(FaceId, &FaceInfo)>, kind: ResolutionKind) -> Self {
        Self {
            request: request.clone(),
            face: face.map(|(id, _)| id),
            family: face.and_then(|(_, info)| info.names().family().map(str::to_owned)),
            kind,
            other_name: None,
            instance: None,
            uninstalled_substitute: None,
            similar_design: false,
            by_alternative: false,
            synthetic_bold: face
                .is_some_and(|(_, info)| request.bold && info.weight() < BOLD_WEIGHT),
            synthetic_italic: face.is_some_and(|(_, info)| request.italic && !info.is_italic()),
            unrequested_bold: face.is_some_and(|(_, info)| !request.bold && info.is_bold()),
            typographic_ascent: false,
            line_height: None,
        }
    }

    /// The request.
    pub fn request(&self) -> &FontRequest {
        &self.request
    }

    /// The chosen face, `None` if there is none ([`ResolutionKind::Missing`]).
    pub fn face(&self) -> Option<FaceId> {
        self.face
    }

    /// The family name of the chosen face.
    pub fn family(&self) -> Option<&str> {
        self.family.as_deref()
    }

    /// How the face was chosen.
    pub fn kind(&self) -> ResolutionKind {
        self.kind
    }

    /// The subfamily name of the instance of a variable font that the request names, such
    /// as "SemiBold", whose default instance is used instead: for
    /// [`ResolutionKind::VariableInstance`], and for [`ResolutionKind::Fallback`] when the
    /// request's [alternative name](FontRequest::alternative) names it.
    pub fn variable_instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// For [`ResolutionKind::Fallback`], the free metric-compatible substitute that would
    /// have been used had it been installed, such as Carlito for Calibri: a font the user
    /// can install. It is that of the request's
    /// [alternative name](FontRequest::alternative) for a family without one. `None` when
    /// neither has one, and when the request is for the free
    /// font itself, whose Microsoft counterpart is not one to advise. A family without
    /// one may have a font of similar design instead:
    /// [`uninstalled_similar_design`](Self::uninstalled_similar_design).
    pub fn uninstalled_substitute(&self) -> Option<&str> {
        match &self.uninstalled_substitute {
            Some(free) if free.likeness == Likeness::Metrics => Some(free.name),
            _ => None,
        }
    }

    /// For [`ResolutionKind::Fallback`], the free font of similar design that would have
    /// been used had it been installed, such as Caladea for Cambria. It would lay out
    /// differently too, but look closer to the requested family. `None` when the family
    /// has none, and when the request is for the free font itself.
    pub fn uninstalled_similar_design(&self) -> Option<&str> {
        match &self.uninstalled_substitute {
            Some(free) if free.likeness == Likeness::Design => Some(free.name),
            _ => None,
        }
    }

    /// For [`ResolutionKind::Fallback`], the request's
    /// [alternative name](FontRequest::alternative) when the face was found by it: it is
    /// the font of that name or a substitute for it. `None` when the face was found
    /// otherwise.
    pub fn alternative(&self) -> Option<&str> {
        self.request
            .alternative
            .as_deref()
            .filter(|_| self.by_alternative)
    }

    /// Whether bold was requested but the face is not bold, so it has to be emboldened
    /// artificially, as Word does.
    pub fn synthetic_bold(&self) -> bool {
        self.synthetic_bold
    }

    /// Whether italic was requested but the face is upright, so it has to be slanted
    /// artificially, as Word does.
    pub fn synthetic_italic(&self) -> bool {
        self.synthetic_italic
    }

    /// Whether the face is the bold one of its family although bold was not requested:
    /// the family has no regular face installed (upright, of a weight closer to 400), and
    /// boldness cannot be taken away, so the text comes out bolder than requested. A face
    /// counts as bold when its style bits and its subfamily name say so: a heavy family of
    /// its own, such as Arial Black, does not, and neither does a face the request names
    /// by its full or PostScript name.
    pub fn unrequested_bold(&self) -> bool {
        self.unrequested_bold
    }

    /// Whether the face stands in for a font whose PDF Word writes with its typographic
    /// ascent, as that font's `USE_TYPO_METRICS` asks (Calibri, as Word's reference of
    /// `tests/corpus/word-rules/E-spacing-condensed.docx` shows): a PDF writer then gives
    /// the face's own typographic ascent as the font's ascent, so that text extractors put
    /// its words where they put Word's. Only a metric-compatible substitute of such a font
    /// does.
    pub fn typographic_ascent(&self) -> bool {
        self.typographic_ascent
    }

    /// How high the lines of text in the face are to be on single line spacing, in
    /// ten-thousandths of the font size, in place of the face's own line height: for a font that
    /// stands in for a family whose line height was measured from Word's output, such as
    /// Georgia, Cambria or Segoe UI, so that the pages break where Word's do. It is a
    /// [`ResolutionKind::Fallback`], or a [`ResolutionKind::MetricCompatible`] substitute with
    /// other lines, as Gelasio is for Georgia. `None` for every other face, which keeps its own,
    /// and for a request without a
    /// [character fallback](FontRequest::character_fallback), whose caller does not say
    /// that it takes the height.
    pub fn line_height(&self) -> Option<u16> {
        self.line_height.map(|line| line.height)
    }

    /// How far below the top of a line of [`line_height`](Self::line_height) its baseline is,
    /// in ten-thousandths of the font size, where that was measured from Word's output too, so
    /// that the text stands where Word's does. `None` where only the height is known: the
    /// baseline then parts the line as the face's own ascent and descent do.
    pub fn line_baseline(&self) -> Option<u16> {
        self.line_height.and_then(|line| line.baseline)
    }

    /// Whether the lines of [`line_height`](Self::line_height) are those of a font for East
    /// Asian text. Such a font has the East Asian characters of its language itself, so a
    /// caller that sets lines puts all the text of the family on these; that a character the
    /// font lacks, which Word draws in another one, such as Hangul in Microsoft YaHei, is on
    /// them too is a hypothesis. The East Asian characters of text in any other font, such as
    /// Georgia, Word draws in another one, whose lines they are on. `false` where there is no
    /// line height.
    ///
    /// ```
    /// use officewright_font::{FontBook, FontOrigin, FontRequest};
    ///
    /// // A book with one font, which stands in for those with and without serifs.
    /// let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/minimal.ttf"))?;
    /// let mut book = FontBook::new();
    /// book.add_bytes_as(data.clone(), FontOrigin::User, "DejaVu Serif")?;
    /// book.add_bytes_as(data, FontOrigin::User, "DejaVu Sans")?;
    ///
    /// let georgia = book.resolve(&FontRequest::new("Georgia").character_fallback(true));
    /// assert!(georgia.line_height().is_some());
    /// assert!(!georgia.line_is_east_asian());
    ///
    /// // Malgun Gothic, by its Korean name.
    /// let malgun = book.resolve(&FontRequest::new("맑은 고딕").character_fallback(true));
    /// assert!(malgun.line_height().is_some());
    /// assert!(malgun.line_is_east_asian());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn line_is_east_asian(&self) -> bool {
        self.line_height
            .is_some_and(|line| line.native_key.is_some())
    }

    /// Whether the output will differ from the document as its author saw it: another
    /// family, another instance, a synthesized style, or a face bolder than requested.
    pub fn is_substitution(&self) -> bool {
        !matches!(self.kind, ResolutionKind::Exact | ResolutionKind::Alias)
            || self.synthetic_bold
            || self.synthetic_italic
            || self.unrequested_bold
    }

    /// What it has in common with every resolution that reports the same thing.
    fn outcome(&self) -> Outcome {
        Outcome {
            family: name_key(&self.request.family),
            bold: self.request.bold,
            italic: self.request.italic,
            face: self.face,
            kind: self.kind,
            synthetic_bold: self.synthetic_bold,
            synthetic_italic: self.synthetic_italic,
            unrequested_bold: self.unrequested_bold,
            line_height: self.line_height,
        }
    }
}

impl fmt::Display for Resolution {
    /// One line for a report, for example `"Calibri" bold → "Carlito" (metric-compatible
    /// substitute)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.request.family)?;
        match (self.request.bold, self.request.italic) {
            (true, true) => f.write_str(" bold italic")?,
            (true, false) => f.write_str(" bold")?,
            (false, true) => f.write_str(" italic")?,
            (false, false) => {}
        }
        let Some(family) = &self.family else {
            return f.write_str(" → no font available");
        };
        write!(f, " → \"{family}\"")?;
        let alternative = self.request.alternative.as_deref().unwrap_or_default();
        match self.kind {
            ResolutionKind::Exact | ResolutionKind::Missing => {}
            ResolutionKind::Alias => f.write_str(" (Windows font alias)")?,
            ResolutionKind::OtherName => {
                let name = match self.other_name {
                    Some(OtherName::Typographic) => "typographic family name",
                    Some(OtherName::Full) => "full name",
                    Some(OtherName::PostScript) | None => "PostScript name",
                };
                write!(f, " (no family of that name; matched by {name})")?;
            }
            ResolutionKind::VariableInstance => write!(
                f,
                " (named instance \"{}\" of a variable font; its default instance is used)",
                self.instance.as_deref().unwrap_or_default()
            )?,
            ResolutionKind::MetricCompatible => f.write_str(" (metric-compatible substitute)")?,
            ResolutionKind::Fallback if self.by_alternative => {
                write!(
                    f,
                    " (fallback; the document gives \"{alternative}\" as the font's other name"
                )?;
                if let Some(instance) = &self.instance {
                    write!(
                        f,
                        ", which is the named instance \"{instance}\" of a variable font; its \
                         default instance is used"
                    )?;
                }
                f.write_str(")")?;
            }
            ResolutionKind::Fallback if self.similar_design => f.write_str(
                " (fallback of similar design; it is not metric-compatible, so text may lay \
                 out differently than in Word)",
            )?,
            ResolutionKind::Fallback => match &self.uninstalled_substitute {
                Some(free) => {
                    f.write_str(" (fallback; ")?;
                    if free.of_alternative {
                        write!(
                            f,
                            "the document gives \"{alternative}\" as the font's other name, whose "
                        )?;
                    }
                    let name = free.name;
                    match free.likeness {
                        Likeness::Metrics => write!(
                            f,
                            "metric-compatible substitute \"{name}\" is not installed)"
                        )?,
                        Likeness::Design if free.of_alternative => {
                            write!(
                                f,
                                "substitute of similar design \"{name}\" is not installed)"
                            )?;
                        }
                        Likeness::Design => {
                            write!(f, "\"{name}\", of similar design, is not installed)")?;
                        }
                    }
                }
                None => f.write_str(" (fallback; not installed)")?,
            },
        }
        match (self.synthetic_bold, self.synthetic_italic) {
            (true, true) => f.write_str(" with synthetic bold and italic")?,
            (true, false) => f.write_str(" with synthetic bold")?,
            (false, true) => f.write_str(" with synthetic italic")?,
            (false, false) => {}
        }
        if self.unrequested_bold {
            f.write_str(", in bold: the family has no regular face installed")?;
        }
        if let Some(line) = self.line_height {
            // Text the face has no glyphs for is drawn in another one, whose lines this does
            // not know.
            write!(
                f,
                ", the text it draws on lines as high as those of \"{}\"",
                line.family
            )?;
            if line.baseline.is_some() {
                f.write_str(", with the same baseline")?;
            }
        }
        Ok(())
    }
}

/// Font names Windows maps to other families: the `FontSubstitutes` key of the
/// registry (`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\FontSubstitutes`) as
/// Windows 10.0.26300 has it. Word resolves these names without telling, so a document
/// that an old Word version wrote with "Times New Roman CYR" shows Times New Roman.
/// The character sets of the registry entries (",204") are left out, since text is
/// Unicode, and so is the one entry that names a style ("Arabic Transparent Bold").
const WINDOWS_ALIASES: [(&str, &str); 23] = [
    ("arabic transparent", "Arial"),
    ("arial baltic", "Arial"),
    ("arial ce", "Arial"),
    ("arial cyr", "Arial"),
    ("arial greek", "Arial"),
    ("arial tur", "Arial"),
    ("courier new baltic", "Courier New"),
    ("courier new ce", "Courier New"),
    ("courier new cyr", "Courier New"),
    ("courier new greek", "Courier New"),
    ("courier new tur", "Courier New"),
    ("helv", "MS Sans Serif"),
    ("helvetica", "Arial"),
    ("ms shell dlg", "Microsoft Sans Serif"),
    ("ms shell dlg 2", "Tahoma"),
    ("tahoma armenian", "Tahoma"),
    ("times", "Times New Roman"),
    ("times new roman baltic", "Times New Roman"),
    ("times new roman ce", "Times New Roman"),
    ("times new roman cyr", "Times New Roman"),
    ("times new roman greek", "Times New Roman"),
    ("times new roman tur", "Times New Roman"),
    ("tms rmn", "MS Serif"),
];

/// The family Windows maps the normalized name `key` to ([`WINDOWS_ALIASES`]).
fn alias_of(key: &str) -> Option<&'static str> {
    WINDOWS_ALIASES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, target)| *target)
}

/// Families of Microsoft fonts and free fonts with the same advance widths and line
/// height, so a document lays out the same with either.
///
/// A pair belongs here only when a measurement against Word's reference render
/// confirms it, not because a README or fontconfig says so. `tests/metric_compatible.rs`
/// measures each pair against Word's render of `tests/corpus/word-rules/E-line-fonts.docx`:
/// the free font sets every word and line as wide as Word set them in the Microsoft
/// font, within what the render resolves, and spaces the lines as far apart. That
/// covers the characters of the document only; Carlito differs from Calibri in one
/// cp1252 character, U+0192 ƒ (1020 units against 625, 0.19 em), which the document
/// does not have. The generic family is the fallback when neither font is installed
/// and the request does not give one.
const METRIC_COMPATIBLE: [(&str, &str, GenericFamily); 4] = [
    ("calibri", "Carlito", GenericFamily::SansSerif),
    ("arial", "Liberation Sans", GenericFamily::SansSerif),
    ("times new roman", "Liberation Serif", GenericFamily::Serif),
    ("courier new", "Liberation Mono", GenericFamily::Monospace),
];

/// Families of Microsoft fonts and free fonts with the same advance widths for the
/// characters of the free font, which has fewer, and with other line heights. The free font
/// lays out as the Microsoft one does on lines of the height [`LINE_HEIGHTS`] gives for
/// that, with its missing characters drawn in another font, so it stands in for it as a
/// metric-compatible substitute where the request says that the caller does both
/// ([`FontRequest::character_fallback`]); the Microsoft font stands in for the free one,
/// whose line height it does not have, as a font of similar design, for such a request too.
/// For every other request a pair says only what kind of font its two are.
///
/// `tests/metric_compatible.rs` measures the pairs as those of [`METRIC_COMPATIBLE`], by
/// Word's render of `tests/corpus/word-rules/E-line-fonts.docx`: Gelasio's own lines are
/// 12 % further apart than Word sets Georgia's. Gelasio has no Cyrillic letters, no small
/// Greek ones but π and μ, and no bullets such as ● and ▪.
const SAME_WIDTHS: [(&str, &str, GenericFamily); 1] =
    [("georgia", "Gelasio", GenericFamily::Serif)];

/// The Microsoft fonts of [`METRIC_COMPATIBLE`] whose PDF Word writes with their
/// typographic ascent as the font descriptor's `/Ascent`, as their `USE_TYPO_METRICS`
/// asks; Word gives a font without that flag its Windows ascent. Their free counterparts
/// do not set the flag, so they take the typographic ascent of their own tables only
/// where they stand in for one of these ([`Resolution::typographic_ascent`]).
///
/// Word's reference of `tests/corpus/word-rules/E-spacing-condensed.docx`, set in
/// Calibri, shows it: its word boxes, which text extractors make from the ascent and
/// descent, are exactly as tall as the size, as the typographic ascent and descent are
/// apart. Those of the `-open` twins in `tests/corpus/reference/generated/`, set in
/// Carlito, which does not set the flag, are as tall as Carlito's Windows ascent and its
/// typographic descent.
const TYPOGRAPHIC_ASCENT: [&str; 1] = ["calibri"];

/// Families of Microsoft fonts and free fonts of similar design that are not
/// metric-compatible: the free font is the closest stand-in and the first fallback, but
/// text lays out differently, so it is reported as a fallback.
///
/// fontconfig's `30-metric-aliases.conf` pairs Cambria with Caladea, wrongly for the
/// Cambria Word uses. In Word's render of `tests/corpus/word-rules/E-line-fonts.docx`
/// every word Word set in Cambria is narrower in Caladea, by 0.48 to 4.27 pt at 11 pt
/// ("Hamburgefonts" by 2.72 pt, 3.7 %; Cambria's digits are up to 0.19 em wider). The line
/// height differs too: computed from Caladea's tables, 12.65 pt at 11 pt by its
/// typographic metrics (it sets `USE_TYPO_METRICS`, which Word honours for some fonts
/// and not for others) or 14.30 pt by its Windows metrics, where Word spaces Cambria's
/// lines 12.90 pt apart. A caller that sets lines of a given height gets Cambria's
/// ([`LINE_HEIGHTS`]).
const SIMILAR_DESIGNS: [(&str, &str, GenericFamily); 1] =
    [("cambria", "Caladea", GenericFamily::Serif)];

/// How Word sets the lines of a family on single line spacing, in ten-thousandths of the
/// font size.
#[derive(Debug, PartialEq, Eq, Hash)]
struct MeasuredLine {
    /// The family's normalized name.
    key: &'static str,
    /// Its name to show.
    family: &'static str,
    /// How far apart the lines are.
    height: u16,
    /// How far the baseline is below the top of the line, where that was measured.
    baseline: Option<u16>,
    /// For a font for East Asian text, its normalized name in the language it is for.
    native_key: Option<&'static str>,
}

impl MeasuredLine {
    /// The lines of `family`, with the normalized name `key`, `height` apart, with their
    /// baseline `baseline` below their top.
    const fn new(key: &'static str, family: &'static str, height: u16, baseline: u16) -> Self {
        Self {
            key,
            family,
            height,
            baseline: Some(baseline),
            native_key: None,
        }
    }

    /// These lines for a font for East Asian text with the normalized name `native_key` in the
    /// language it is for.
    const fn also(self, native_key: &'static str) -> Self {
        Self {
            native_key: Some(native_key),
            ..self
        }
    }
}

/// How far apart Word sets the lines of a family on single line spacing, and where in them
/// their baseline is. A font that stands in for one of these without its metrics takes this
/// height ([`Resolution::line_height`]), so that a page holds as many lines as Word's does,
/// and the baseline ([`Resolution::line_baseline`]), so that the text stands where Word's
/// does, where the request says that the caller sets lines of it
/// ([`FontRequest::character_fallback`]). A substitute of [`METRIC_COMPATIBLE`] has the line
/// height itself and keeps its own lines; the rows of those four families are for text whose
/// substitute is missing too.
///
/// The numbers are measured from what Word shows, the baselines in the PDFs it exports and
/// the shading of its lines, and never read from a font file. The fourth digit of a height
/// counts: on a page of 47 lines of 12 pt, half a thousandth adds up to 0.3 pt, and less can
/// decide whether a line still fits.
///
/// The heights are the least-squares ones of the cases that family 2 of `tools/word-sweep`
/// shows (`tests/corpus/word-sweep/S2.json`): the group `named`, twelve lines of a font at
/// each of up to ten sizes from 8 to 36 pt, and the group `size` for Arial, Calibri and Times
/// New Roman. Word puts baselines on the dots of the printer it lays out for, 0.12 pt apart;
/// beside each row is what one dot over the lines of a case allows in all its cases. The
/// baselines are the least-squares ones of the first lines of the same cases, whose text
/// begins 84 pt down the page, each case within 0.13 pt; the fourth digit of a baseline says
/// nothing. The 109 cases of these rows that the table holds out agree. The lines were measured
/// in the regular face: that those of a family's bold and italic faces are alike is a
/// hypothesis.
///
/// The fonts for East Asian text, which documents name in English or in the language of the
/// text, have these lines for all their text ([`Resolution::line_is_east_asian`]). SimSun and MS
/// Gothic are not here: a caller that sets lines has theirs, 1.297 em high, for the East Asian
/// text of every font without a row of its own.
///
/// Georgia's height has other documents that show it too:
/// `tests/corpus/word-rules/E-line-fonts.docx`, 12.496 pt at 11 pt and 13.643 pt at 12 pt over
/// nine lines each, and `tests/corpus/business/contract-usds-statement-of-objectives.docx`,
/// 13.635 pt at 12 pt over 13 lines. Its baseline is that of `E-line-fonts.docx`, whose shading
/// shows the top of the line on page 7 of the reference: by the pixel rows of the letters' feet
/// and the distances of the lines, the first baseline is 10.07 to 10.12 pt below it at 11 pt and
/// 10.89 to 11.07 pt at 12 pt, which allows 0.9155 to 0.9195 em, give or take the 0.01 em
/// of a dot. The cases of the sweep allow 0.914 to 0.921 em, each within a dot.
const LINE_HEIGHTS: [MeasuredLine; 32] = [
    // 1.2206 to 1.2210 em.
    MeasuredLine::new("aptos", "Aptos", 12208, 9401),
    // 1.2205 to 1.2210 em.
    MeasuredLine::new("aptos display", "Aptos Display", 12208, 9407),
    // 1.1499 to 1.1501 em.
    MeasuredLine::new("arial", "Arial", 11500, 9387),
    // 1.2426 to 1.2428 em.
    MeasuredLine::new("book antiqua", "Book Antiqua", 12427, 9620),
    // 1.2207 to 1.2209 em.
    MeasuredLine::new("calibri", "Calibri", 12208, 9529),
    // 1.2206 to 1.2210 em.
    MeasuredLine::new("calibri light", "Calibri Light", 12208, 9535),
    // 1.1719 to 1.1727 em.
    MeasuredLine::new("cambria", "Cambria", 11723, 9523),
    // 1.2205 to 1.2210 em.
    MeasuredLine::new("candara", "Candara", 12208, 9548),
    // 1.2256 to 1.2264 em.
    MeasuredLine::new("century gothic", "Century Gothic", 12259, 10072),
    // 1.1707 to 1.1713 em.
    MeasuredLine::new("consolas", "Consolas", 11710, 9208),
    // 1.2205 to 1.2210 em.
    MeasuredLine::new("constantia", "Constantia", 12208, 9542),
    // 1.2206 to 1.2210 em.
    MeasuredLine::new("corbel", "Corbel", 12208, 9532),
    // 1.1326 to 1.1332 em.
    MeasuredLine::new("courier new", "Courier New", 11328, 8341),
    // 1.3543 to 1.3548 em.
    MeasuredLine::new("dengxian", "DengXian", 13545, 9670).also("等线"),
    // 1.1335 to 1.1342 em.
    MeasuredLine::new("franklin gothic book", "Franklin Gothic Book", 11338, 9181),
    // 1.1247 to 1.1253 em.
    MeasuredLine::new("garamond", "Garamond", 11250, 8639),
    // 1.1359 to 1.1364 em.
    MeasuredLine::new("georgia", "Georgia", 11361, 9180),
    // 1.1595 to 1.1601 em.
    MeasuredLine::new("gill sans mt", "Gill Sans MT", 11597, 9304),
    // 1.7293 to 1.7298 em.
    MeasuredLine::new("malgun gothic", "Malgun Gothic", 17296, 12907).also("맑은 고딕"),
    // 1.7293 to 1.7299 em.
    MeasuredLine::new("microsoft jhenghei", "Microsoft JhengHei", 17296, 12768).also("微軟正黑體"),
    // 1.7135 to 1.7153 em, with the baseline 1.2445 to 1.2640 em below the top of the line, by
    // one document, which is not of the sweep: `tests/corpus/generated/quote-zh.docx`. The page
    // of its reference has 15 lines in the font from the top margin to its last line, one at
    // 14 pt, one at 20 pt and 13 at 10.5 pt, seven of them with digits in Arial beside them.
    // Within these bounds all 22 baselines can be within a dot of their places; with the
    // numbers of the row seven are a dot off and the others on it. The last four lines are
    // 18.0 pt apart each, 1.714 em.
    MeasuredLine::new("microsoft yahei", "Microsoft YaHei", 17150, 12560).also("微软雅黑"),
    // 1.3614 to 1.3625 em, in the TrueType build, which the sweep had. Word sets the lines of
    // the CFF build further apart, 1.519 em (`E-line-fonts`).
    MeasuredLine::new("noto sans", "Noto Sans", 13620, 10687),
    // 1.3490 to 1.3496 em.
    MeasuredLine::new("palatino linotype", "Palatino Linotype", 13493, 10499),
    // 1.3297 to 1.3305 em.
    MeasuredLine::new("segoe ui", "Segoe UI", 13301, 10809),
    // 1.3299 to 1.3305 em.
    MeasuredLine::new("segoe ui light", "Segoe UI Light", 13301, 10808),
    // 1.3169 to 1.3175 em.
    MeasuredLine::new("sylfaen", "Sylfaen", 13171, 10080),
    // 1.2068 to 1.2073 em.
    MeasuredLine::new("tahoma", "Tahoma", 12070, 10016),
    // 1.1499 to 1.1501 em.
    MeasuredLine::new("times new roman", "Times New Roman", 11500, 9342),
    // 1.1610 to 1.1615 em.
    MeasuredLine::new("trebuchet ms", "Trebuchet MS", 11612, 9402),
    // 1.2150 to 1.2155 em.
    MeasuredLine::new("verdana", "Verdana", 12152, 10079),
    // 1.1098 to 1.1104 em.
    MeasuredLine::new("wingdings", "Wingdings", 11100, 9013),
    // 1.6726 to 1.6732 em.
    MeasuredLine::new("yu gothic light", "Yu Gothic Light", 16729, 11835).also("游ゴシック light"),
];

/// The lines of the family of [`LINE_HEIGHTS`] that the normalized name `key` stands for, for a
/// `request` whose caller sets lines of a given height.
fn measured_line_height(key: &str, request: &FontRequest) -> Option<&'static MeasuredLine> {
    let family = alias_of(key).map_or_else(|| key.to_owned(), name_key);
    LINE_HEIGHTS
        .iter()
        .filter(|_| request.character_fallback)
        .find(|line| line.key == family || line.native_key == Some(&*family))
}

/// The other font of a pair of [`METRIC_COMPATIBLE`], [`SAME_WIDTHS`] or
/// [`SIMILAR_DESIGNS`] that a family belongs to, whichever side it is on.
#[derive(Clone, Copy)]
struct Pair {
    /// The other font: a free font's family name, or a Microsoft font's normalized
    /// name, which is for looking it up only, never for showing.
    other: &'static str,
    generic: GenericFamily,
    /// Whether `other` is the free font, not the Microsoft one.
    other_is_free: bool,
}

impl Pair {
    /// The pair whose other font sets the text of `family` as `family` does, for a request
    /// that has a character fallback or not.
    fn with_metrics(family: &str, character_fallback: bool) -> Option<Self> {
        Self::of(&METRIC_COMPATIBLE, family).or_else(|| {
            Self::of(&SAME_WIDTHS, family).filter(|pair| character_fallback && pair.other_is_free)
        })
    }

    /// The pair whose other font looks like `family` but sets its text otherwise, for a
    /// request that has a character fallback or not.
    fn with_design(family: &str, character_fallback: bool) -> Option<Self> {
        Self::of(&SIMILAR_DESIGNS, family).or_else(|| {
            Self::of(&SAME_WIDTHS, family).filter(|pair| character_fallback && !pair.other_is_free)
        })
    }

    /// The pair of `pairs` that the family with the normalized name `family` is in.
    fn of(pairs: &[(&'static str, &'static str, GenericFamily)], family: &str) -> Option<Self> {
        pairs.iter().find_map(|&(microsoft, free, generic)| {
            if microsoft == family {
                Some((free, true))
            } else if name_key(free) == family {
                Some((microsoft, false))
            } else {
                None
            }
            .map(|(other, other_is_free)| Self {
                other,
                generic,
                other_is_free,
            })
        })
    }
}

/// Fallback families for each generic family, in order of preference: the Microsoft
/// font, its metric-compatible substitutes, then fonts common on macOS and Linux. A
/// requested family that is in one of these lists has that generic family.
///
/// Word itself falls back through the Windows font mapper, which weighs the PANOSE,
/// character set and pitch that the document's font table records; these lists stand for
/// it by the generic family alone. A family the table says nothing about falls back to
/// Times New Roman in Word (`contract-hhs-teaming-agreement`, Helvetica Neue), which a
/// request asks for with [`FontRequest::generic_if_unknown`].
const FALLBACKS: [(GenericFamily, [&str; 6]); 3] = [
    (
        GenericFamily::SansSerif,
        [
            "Arial",
            "Liberation Sans",
            "Arimo",
            "Helvetica",
            "DejaVu Sans",
            "Noto Sans",
        ],
    ),
    (
        GenericFamily::Serif,
        [
            "Times New Roman",
            "Liberation Serif",
            "Tinos",
            "Times",
            "DejaVu Serif",
            "Noto Serif",
        ],
    ),
    (
        GenericFamily::Monospace,
        [
            "Courier New",
            "Liberation Mono",
            "Cousine",
            "Courier",
            "DejaVu Sans Mono",
            "Noto Sans Mono",
        ],
    ),
];

/// The generic families of common fonts of Windows and Office that have no substitute, by
/// normalized name: Word has them, so text that asks for one looks in Word as its kind
/// does, also where the document's font table has no entry for it or a wrong one, as other
/// programs write (LibreOffice gives Segoe UI and Tahoma as serif fonts). The symbol fonts
/// are among those without serifs, as which text in them is drawn.
///
/// They are the families of Microsoft's lists of the fonts of Windows 10 and 11 and of the
/// cloud fonts of Office, and some that earlier versions installed, such as Arial Unicode MS,
/// whose Latin letters clearly have serifs, have none or are all of one width. A family that
/// is a weight, a width or an optical size of another is not listed beside it
/// ([`STYLE_WORDS`]). Scripts, handwriting and ornamental fonts have no fallback of their
/// kind, and of the fonts for East Asian and other scripts only some are listed.
const KNOWN_FAMILIES: [(GenericFamily, &[&str]); 3] = [
    (
        GenericFamily::SansSerif,
        &[
            "abadi",
            "agency fb",
            "aptos",
            "arial nova",
            "arial rounded mt bold",
            "arial unicode ms",
            "avenir next lt pro",
            "bahnschrift",
            "berlin sans fb",
            "bierstadt",
            "biome",
            "britannic bold",
            "candara",
            "century gothic",
            "comic sans ms",
            "congenial",
            "corbel",
            "daytona",
            "dengxian",
            "dubai",
            "ebrima",
            "eras bold itc",
            "eras demi itc",
            "eras light itc",
            "eras medium itc",
            "franklin gothic",
            "gadugi",
            "gill sans",
            "gill sans mt",
            "gill sans nova",
            "grandview",
            "grotesque",
            "haettenschweiler",
            "impact",
            "leelawadee",
            "leelawadee ui",
            "lucida sans",
            "lucida sans unicode",
            "maiandra gd",
            "malgun gothic",
            "microsoft jhenghei",
            "microsoft jhenghei ui",
            "microsoft sans serif",
            "microsoft yahei",
            "microsoft yahei ui",
            "ms reference sans serif",
            "ms sans serif",
            "neue haas grotesk text pro",
            "news gothic mt",
            "nirmala text",
            "nirmala ui",
            "posterama",
            "quire sans",
            "seaford",
            "segoe ui",
            "segoe ui emoji",
            "segoe ui historic",
            "segoe ui symbol",
            "segoe ui variable",
            "selawik",
            "skeena",
            "source sans pro",
            "speak pro",
            "tahoma",
            "tenorite",
            "trade gothic next",
            "trade gothic next rounded",
            "trebuchet ms",
            "tw cen mt",
            "univers",
            "verdana",
            "verdana pro",
            "webdings",
            "wingdings 2",
            "wingdings 3",
            "等线",
        ],
    ),
    (
        GenericFamily::Serif,
        &[
            "amasis mt pro",
            "aptos serif",
            "baskerville old face",
            "bell mt",
            "bernard mt condensed",
            "bodoni mt",
            "bodoni mt poster compressed",
            "book antiqua",
            "bookman old style",
            "californian fb",
            "calisto mt",
            "cambria math",
            "centaur",
            "century",
            "century schoolbook",
            "constantia",
            "cooper black",
            "elephant",
            "elephant pro",
            "footlight mt light",
            "garamond",
            "georgia pro",
            "gloucester mt extra condensed",
            "goudy old style",
            "high tower text",
            "lucida bright",
            "lucida fax",
            "modern no. 20",
            "ms serif",
            "palatino linotype",
            "perpetua",
            "perpetua titling mt",
            "rockwell",
            "rockwell nova",
            "sabon next lt",
            "sagona",
            "sitka",
            "sylfaen",
            "tisa offc serif pro",
            "walbaum",
        ],
    ),
    (
        GenericFamily::Monospace,
        &[
            "aptos mono",
            "cascadia code",
            "cascadia mono",
            "consolas",
            "lucida console",
            "lucida sans typewriter",
            "ocr a extended",
            "ocrb",
        ],
    ),
];

/// The families for East Asian text on Microsoft's lists of the fonts of Windows 10 and 11 and
/// of the cloud fonts of Office that are of no known kind above, by normalized name, in
/// English and most also in the language they are for: Word has them, so text in one is not on
/// the lines of the other name a document gives it ([`FontBook::resolve`]). `KNOWN_FAMILIES`
/// has the others.
///
/// Those whose lines [`LINE_HEIGHTS`] has are here by the names that are not known above, for
/// their weights, such as "微软雅黑 Light".
const EAST_ASIAN_FAMILIES: [&str; 101] = [
    // Simplified Chinese.
    "simsun",
    "宋体",
    "simsun-extb",
    "simsun-extg",
    "nsimsun",
    "新宋体",
    "simhei",
    "黑体",
    "fangsong",
    "仿宋",
    "kaiti",
    "楷体",
    "微软雅黑",
    "stcaiyun",
    "华文彩云",
    "stfangsong",
    "华文仿宋",
    "sthupo",
    "华文琥珀",
    "stkaiti",
    "华文楷体",
    "stxihei",
    "华文细黑",
    "stxingkai",
    "华文行楷",
    "stxinwei",
    "华文新魏",
    "stzhongsong",
    "华文中宋",
    // Traditional Chinese.
    "pmingliu",
    "新細明體",
    "pmingliu-extb",
    "新細明體-extb",
    "mingliu",
    "細明體",
    "mingliu-extb",
    "細明體-extb",
    "mingliu_hkscs",
    "細明體_hkscs",
    "mingliu_hkscs-extb",
    "細明體_hkscs-extb",
    "mingliu_mscs",
    "mingliu_mscs-extb",
    "dfkai-sb",
    "標楷體",
    "微軟正黑體",
    // Japanese.
    "ms gothic",
    "ｍｓ ゴシック",
    "ms pgothic",
    "ｍｓ ｐゴシック",
    "ms ui gothic",
    "ms mincho",
    "ｍｓ 明朝",
    "ms pmincho",
    "ｍｓ ｐ明朝",
    "meiryo",
    "メイリオ",
    "meiryo ui",
    "yu gothic",
    "游ゴシック",
    "yu gothic ui",
    "yu mincho",
    "游明朝",
    "biz udgothic",
    "biz udpgothic",
    "biz udmincho",
    "biz udpmincho",
    "ud digi kyokasho n-b",
    "ud digi kyokasho n-r",
    "ud digi kyokasho nk-b",
    "ud digi kyokasho nk-r",
    "ud digi kyokasho np-b",
    "ud digi kyokasho np-r",
    "hggothice",
    "hgpgothice",
    "hgsgothice",
    "hgmarugothicmpro",
    "hgminchoe",
    "hgpminchoe",
    "hgsminchoe",
    "hgsoeikakugothicub",
    "hgpsoeikakugothicub",
    "hgssoeikakugothicub",
    // Korean.
    "batang",
    "바탕",
    "batangche",
    "바탕체",
    "gungsuh",
    "궁서",
    "gungsuhche",
    "궁서체",
    "dotum",
    "돋움",
    "dotumche",
    "돋움체",
    "gulim",
    "굴림",
    "gulimche",
    "굴림체",
    "맑은 고딕",
    "microsoft gothicneo",
];

/// The words that name a weight, a width or an optical size at the end of the name of a
/// family of its own, such as "Source Sans Pro SemiBold" and "Segoe UI Variable Small":
/// the family is of the kind of the one named without them. Some are shortened as the
/// fonts of Windows and Office shorten them ("Gill Sans Nova Cond XBd").
const STYLE_WORDS: [&str; 35] = [
    "banner",
    "black",
    "bold",
    "book",
    "cond",
    "condensed",
    "demi",
    "demibold",
    "display",
    "ext",
    "extra",
    "extrabold",
    "extralight",
    "heading",
    "heavy",
    "hv",
    "hvycd",
    "light",
    "lt",
    "medium",
    "narrow",
    "regular",
    "roman",
    "semi",
    "semibold",
    "semicondensed",
    "semilight",
    "small",
    "subheading",
    "text",
    "thin",
    "ultra",
    "ultralight",
    "ultrathin",
    "xbd",
];

/// The generic family that the family with the normalized name `family` is known to have:
/// that of a list it is in, or that the family it is a weight, a width or an optical size of
/// is in.
fn known_generic(family: &str) -> Option<GenericFamily> {
    of_base_family(family, listed_generic)
}

/// Whether the family with the normalized name `family` is one of [`EAST_ASIAN_FAMILIES`], or
/// a weight, a width or an optical size of one.
fn is_known_east_asian(family: &str) -> bool {
    let listed = |name: &str| EAST_ASIAN_FAMILIES.contains(&name).then_some(());
    of_base_family(family, listed).is_some()
}

/// What `find` gives for the family with the normalized name `family`, or for the family it
/// is a weight, a width or an optical size of.
fn of_base_family<T>(family: &str, find: impl Fn(&str) -> Option<T>) -> Option<T> {
    let mut family = family;
    // Word lets one type 31 characters of a font's name (MS-OI29500 §17.8.3.10(a)), though it
    // keeps longer names it reads, so the last word of a name that long may be cut: "Segoe UI
    // Variable Display Semib".
    let mut cut = family.encode_utf16().count() == LONGEST_NAME;
    loop {
        let found = find(family);
        if found.is_some() {
            return found;
        }
        let (rest, word) = family.rsplit_once(' ')?;
        let is_word = |style: &&str| *style == word || (cut && style.starts_with(word));
        if !STYLE_WORDS.iter().any(is_word) {
            return None;
        }
        cut = false;
        family = rest;
    }
}

/// The most UTF-16 code units of a font's name one can type in Word.
const LONGEST_NAME: usize = 31;

/// The generic family of the pair or list that has the normalized name `family`.
fn listed_generic(family: &str) -> Option<GenericFamily> {
    let pairs = [&METRIC_COMPATIBLE[..], &SAME_WIDTHS, &SIMILAR_DESIGNS];
    if let Some(pair) = pairs.iter().find_map(|pairs| Pair::of(pairs, family)) {
        return Some(pair.generic);
    }
    let fallback = FALLBACKS
        .iter()
        .find(|(_, names)| names.iter().any(|name| name_key(name) == family));
    fallback.map(|(generic, _)| *generic).or_else(|| {
        KNOWN_FAMILIES
            .iter()
            .find(|(_, names)| names.contains(&family))
            .map(|(generic, _)| *generic)
    })
}

/// What the tables here know of a family, for its fallback.
struct Known {
    generic: Option<GenericFamily>,
    /// Its free substitute, or else the free font of similar design.
    free: Option<Uninstalled>,
}

impl Known {
    /// Of the family that the normalized name `key` stands for: the font Windows takes for
    /// it, or the name itself, for a request that has a character fallback or not.
    fn of(key: &str, of_alternative: bool, character_fallback: bool) -> Self {
        let family = alias_of(key).map_or_else(|| key.to_owned(), name_key);
        let metrics = Pair::with_metrics(&family, character_fallback);
        let design = Pair::with_design(&family, character_fallback);
        let free = |pair: Option<Pair>, likeness| {
            pair.filter(|pair| pair.other_is_free)
                .map(|pair| Uninstalled {
                    name: pair.other,
                    likeness,
                    of_alternative,
                })
        };
        Self {
            generic: known_generic(&family),
            free: free(metrics, Likeness::Metrics).or(free(design, Likeness::Design)),
        }
    }
}

/// The weight from which a face counts as bold. Word knows only bold on or off; a
/// lighter face is emboldened artificially. 600 is `FW_SEMIBOLD` among the weights of
/// Windows' LOGFONT. The threshold is ours: Microsoft does not document when Word or
/// Windows embolden, so it is to be checked against Word reference renders once the
/// corpus has them (Milestone 4).
const BOLD_WEIGHT: u16 = 600;

impl FontBook {
    /// Finds the face for a request, without caching or reporting; [`FontResolver`]
    /// does both.
    ///
    /// In order, the first that is installed wins:
    ///
    /// 1. A face whose family name (name ID 1, in any language) is the requested one,
    ///    compared without regard to case. This is how Word names fonts: "Calibri
    ///    Light" is a family of its own.
    /// 2. The family Windows maps the name to, such as Times New Roman for "Times" or
    ///    "Times New Roman CYR".
    /// 3. A face whose typographic family name (16), full name (4) or PostScript name
    ///    (6) is the requested one.
    /// 4. A named instance of a variable font, such as "Bahnschrift SemiBold". Only the
    ///    default instance of a variable font is used yet; the resolution says so.
    /// 5. The metric-compatible substitute: Carlito for Calibri, Liberation Sans, Serif
    ///    and Mono for Arial, Times New Roman and Courier New, and the other way round,
    ///    so a document written in Carlito uses Calibri where only Calibri is installed.
    ///    For a request with a [character fallback](FontRequest::character_fallback) also
    ///    Gelasio for Georgia, on lines of Georgia's height and baseline
    ///    ([`line_height`](Resolution::line_height),
    ///    [`line_baseline`](Resolution::line_baseline)).
    /// 6. A font of similar design that lays out differently: Caladea for Cambria, and
    ///    Cambria for Caladea; for a request with a character fallback also Georgia for
    ///    Gelasio. It is reported as a fallback.
    /// 7. The font of the request's [alternative name](FontRequest::alternative), found by
    ///    the steps above, a substitute for it included. It is reported as a fallback.
    /// 8. A common font of the request's generic family, or of the family's own if it
    ///    is a known one, else of that of the alternative name, else of the request's
    ///    [`generic_if_unknown`](FontRequest::generic_if_unknown).
    ///
    /// Among the faces of the family, the one closest to the requested style wins:
    /// upright text takes an upright face if there is one, then the closest weight
    /// wins, and italic text takes an italic face of that weight if there is one, else
    /// an upright face slanted (synthetic italic). Ties go to document fonts, then user
    /// fonts, then system fonts.
    pub fn resolve(&self, request: &FontRequest) -> Resolution {
        let key = name_key(&request.family);
        if key.is_empty() {
            return Resolution::new(request, None, ResolutionKind::Missing);
        }
        if let Some(found) = self.resolve_name(&key, request) {
            return found;
        }
        let line_height = measured_line_height(&key, request);
        // Word has the common fonts, so the text looks there as the first of the two names
        // that is one of them does, and is on its lines.
        let family = Known::of(&key, false, request.character_fallback);
        let unknown = family.generic.is_none() && !is_known_east_asian(&key);
        let alternative = request.alternative.as_deref().map(name_key);
        let alternative = alternative.filter(|name| !name.is_empty() && *name != key);
        if let Some(found) = alternative
            .as_deref()
            .and_then(|name| self.resolve_name(name, request))
        {
            return Resolution {
                by_alternative: true,
                kind: ResolutionKind::Fallback,
                line_height: line_height.or(found.line_height.filter(|_| unknown)),
                ..found
            };
        }
        let other_line_height = alternative
            .as_deref()
            .filter(|_| unknown)
            .and_then(|name| measured_line_height(name, request));
        let other = alternative.map(|name| Known::of(&name, true, request.character_fallback));
        let generic = request
            .generic
            .or(family.generic)
            .or(other.as_ref().and_then(|other| other.generic))
            .unwrap_or(request.unknown_generic);
        // Neither substitute is installed; the report names the free one there is, the
        // font a user can install.
        let uninstalled = family.free.or_else(|| other.and_then(|other| other.free));
        let fallbacks = FALLBACKS
            .iter()
            .find(|(candidate, _)| *candidate == generic)
            .map(|(_, names)| names.as_slice())
            .unwrap_or_default();
        for name in fallbacks {
            if let Some(face) = self.find_any(name, request) {
                return Resolution {
                    uninstalled_substitute: uninstalled,
                    line_height: line_height.or(other_line_height),
                    ..Resolution::new(request, Some(face), ResolutionKind::Fallback)
                };
            }
        }
        Resolution::new(request, None, ResolutionKind::Missing)
    }

    /// The face for `request` that the family with the normalized name `key` leads to:
    /// steps 1 to 6 of [`resolve`](Self::resolve), all but the fallbacks.
    fn resolve_name(&self, key: &str, request: &FontRequest) -> Option<Resolution> {
        if let Some(face) = self.find_family(key, request) {
            return Some(Resolution::new(request, Some(face), ResolutionKind::Exact));
        }
        let alias = alias_of(key);
        if let Some(face) = alias.and_then(|target| self.find_family(&name_key(target), request)) {
            return Some(Resolution::new(request, Some(face), ResolutionKind::Alias));
        }
        if let Some((face, other_name)) = self.find_other_name(key, request) {
            let named = matches!(other_name, OtherName::Full | OtherName::PostScript);
            let resolution = Resolution::new(request, Some(face), ResolutionKind::OtherName);
            return Some(Resolution {
                other_name: Some(other_name),
                // A full or PostScript name names the face, its weight included.
                unrequested_bold: resolution.unrequested_bold && !named,
                ..resolution
            });
        }
        if let Some((face, instance)) = self.find_instance(key, request) {
            return Some(Resolution {
                instance: Some(instance.to_owned()),
                ..Resolution::new(request, Some(face), ResolutionKind::VariableInstance)
            });
        }
        // The family the name stands for: the alias target, or the name itself.
        let family = alias.map_or_else(|| key.to_owned(), name_key);
        let line_height = measured_line_height(key, request);
        let known = Pair::with_metrics(&family, request.character_fallback);
        if let Some(face) = known.and_then(|pair| self.find_other(pair, request)) {
            // A font of the same line height has it from its own tables.
            let own_lines = Pair::of(&METRIC_COMPATIBLE, &family).is_some();
            return Some(Resolution {
                typographic_ascent: TYPOGRAPHIC_ASCENT.contains(&family.as_str()),
                line_height: line_height.filter(|_| !own_lines),
                ..Resolution::new(request, Some(face), ResolutionKind::MetricCompatible)
            });
        }
        let similar_design = Pair::with_design(&family, request.character_fallback);
        let face = similar_design.and_then(|pair| self.find_other(pair, request))?;
        Some(Resolution {
            similar_design: true,
            line_height,
            ..Resolution::new(request, Some(face), ResolutionKind::Fallback)
        })
    }

    /// The face of the family with the normalized name `key` that best fits the style
    /// of `request`.
    fn find_family(&self, key: &str, request: &FontRequest) -> Option<(FaceId, &FaceInfo)> {
        self.best(request, |face| {
            let found = face.keys().families.iter().any(|name| name == key);
            found.then_some((face.weight(), face.is_italic(), ()))
        })
        .map(|(face, ())| face)
    }

    /// The best face with `key` as its typographic family, full or PostScript name.
    fn find_other_name(
        &self,
        key: &str,
        request: &FontRequest,
    ) -> Option<((FaceId, &FaceInfo), OtherName)> {
        type Matches = fn(&FaceInfo, &str) -> bool;
        let tiers: [(OtherName, Matches); 3] = [
            (OtherName::Typographic, |face, key| {
                face.keys()
                    .typographic_families
                    .iter()
                    .any(|name| name == key)
            }),
            (OtherName::Full, |face, key| {
                face.keys().full_names.iter().any(|name| name == key)
            }),
            (OtherName::PostScript, |face, key| {
                face.keys().postscript_name.as_deref() == Some(key)
            }),
        ];
        tiers.iter().find_map(|&(other_name, matches)| {
            self.best(request, |face| {
                matches(face, key).then_some((face.weight(), face.is_italic(), other_name))
            })
        })
    }

    /// The best face with a named instance called `key`: one of the face's family names
    /// followed by the instance's words other than Regular, Bold and Italic, in any
    /// order. Returns the instance's subfamily name too.
    fn find_instance(
        &self,
        key: &str,
        request: &FontRequest,
    ) -> Option<((FaceId, &FaceInfo), &str)> {
        self.best(request, |face| {
            let instance = face.keys().instance(key)?;
            Some((instance.weight, instance.italic, instance.name.as_str()))
        })
    }

    /// Among the faces that `style` matches, giving each a weight, a slant and a value
    /// to return, the closest to the requested style; ties go to the origin, then to
    /// the face added first.
    fn best<'a, T>(
        &'a self,
        request: &FontRequest,
        style: impl Fn(&'a FaceInfo) -> Option<(u16, bool, T)>,
    ) -> Option<((FaceId, &'a FaceInfo), T)> {
        self.faces()
            .filter_map(|(id, face)| style(face).map(|style| (id, face, style)))
            .min_by_key(|(id, face, (weight, italic, _))| {
                (
                    style_distance(*weight, *italic, request),
                    origin_rank(face.origin()),
                    *id,
                )
            })
            .map(|(id, face, (_, _, value))| ((id, face), value))
    }

    /// The best face of the other font of `pair`: a free font by any of its names, a
    /// Microsoft font by its family name only, since another of its families may have
    /// that typographic name (Calibri Light's is Calibri) without its metrics.
    fn find_other(&self, pair: Pair, request: &FontRequest) -> Option<(FaceId, &FaceInfo)> {
        if pair.other_is_free {
            self.find_any(pair.other, request)
        } else {
            self.find_family(pair.other, request)
        }
    }

    /// The best face of `family` by any of its names.
    fn find_any(&self, family: &str, request: &FontRequest) -> Option<(FaceId, &FaceInfo)> {
        let key = name_key(family);
        self.find_family(&key, request)
            .or_else(|| self.find_other_name(&key, request).map(|(face, _)| face))
    }
}

/// How far a face's style is from the requested one, compared in this order: an italic
/// face for upright text, since a slant cannot be taken away; how far the weight is
/// from 400, or 700 for bold; an upright face for italic text, which is slanted instead.
///
/// For italic text the weight comes before the slant, as in Word: with Noto Sans
/// Regular, Bold and Bold Italic installed and no Italic, Word draws italic text in
/// Regular slanted by a third, not in Bold Italic (`E-italic-missing`, issue #82). The
/// same order gives bold italic text in a family without a Bold Italic face the Bold face
/// slanted rather than the Italic face emboldened, which no Word reference shows yet
/// (issue #245).
fn style_distance(weight: u16, italic: bool, request: &FontRequest) -> (bool, u16, bool) {
    let target: u16 = if request.bold { 700 } else { 400 };
    (
        italic && !request.italic,
        weight.abs_diff(target),
        !italic && request.italic,
    )
}

fn origin_rank(origin: FontOrigin) -> u8 {
    match origin {
        FontOrigin::Document => 0,
        FontOrigin::User => 1,
        FontOrigin::System => 2,
    }
}

/// Resolves the font requests of a document against a [`FontBook`], remembers the
/// answers and keeps the report of substitutions.
///
/// ```
/// use officewright_font::{FontBook, FontRequest, FontResolver, ResolutionKind};
///
/// let book = FontBook::new();
/// let mut resolver = FontResolver::new(&book);
/// assert_eq!(resolver.resolve(&FontRequest::new("Calibri")).kind(), ResolutionKind::Missing);
/// assert_eq!(resolver.substitutions().len(), 1);
/// assert_eq!(
///     resolver.substitutions()[0].to_string(),
///     "\"Calibri\" → no font available"
/// );
/// ```
///
/// A resolver borrows its book; [`from_shared`](Self::from_shared) makes one that
/// shares it instead, for a resolver that must outlive the borrow.
#[derive(Debug)]
pub struct FontResolver<'a> {
    book: BookRef<'a>,
    cache: HashMap<RequestKey, Resolution>,
    substitutions: Vec<Resolution>,
    /// The outcomes of `substitutions`.
    reported: HashSet<Outcome>,
}

/// The book of a [`FontResolver`], borrowed or shared.
#[derive(Debug)]
enum BookRef<'a> {
    Borrowed(&'a FontBook),
    Shared(Arc<FontBook>),
}

impl Deref for BookRef<'_> {
    type Target = FontBook;

    fn deref(&self) -> &FontBook {
        match self {
            Self::Borrowed(book) => book,
            Self::Shared(book) => book,
        }
    }
}

impl FontResolver<'static> {
    /// A resolver with an empty report that shares `book` instead of borrowing it, so
    /// it can be kept as long as needed, for example in a handle of the C ABI.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use officewright_font::{FontBook, FontRequest, FontResolver, ResolutionKind};
    ///
    /// let mut book = FontBook::new();
    /// book.add_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data"))?;
    /// let mut resolver = FontResolver::from_shared(Arc::new(book));
    /// let resolution = resolver.resolve(&FontRequest::new("Officewright Test"));
    /// assert_eq!(resolution.kind(), ResolutionKind::Exact);
    /// # Ok::<(), officewright_font::Error>(())
    /// ```
    pub fn from_shared(book: Arc<FontBook>) -> Self {
        Self::with(BookRef::Shared(book))
    }
}

impl<'a> FontResolver<'a> {
    /// A resolver with an empty report.
    pub fn new(book: &'a FontBook) -> Self {
        Self::with(BookRef::Borrowed(book))
    }

    fn with(book: BookRef<'a>) -> Self {
        Self {
            book,
            cache: HashMap::new(),
            substitutions: Vec::new(),
            reported: HashSet::new(),
        }
    }

    /// The book the resolver resolves against, to [`load`](FontBook::load) the faces it
    /// chooses.
    pub fn book(&self) -> &FontBook {
        &self.book
    }

    /// Resolves a request like [`FontBook::resolve`]. A request that leads to a
    /// substitution is added to the report the first time it is resolved.
    pub fn resolve(&mut self, request: &FontRequest) -> &Resolution {
        let book = &*self.book;
        let (substitutions, reported) = (&mut self.substitutions, &mut self.reported);
        self.cache.entry(request.key()).or_insert_with(|| {
            let resolution = book.resolve(request);
            if resolution.is_substitution() && reported.insert(resolution.outcome()) {
                substitutions.push(resolution.clone());
            }
            resolution
        })
    }

    /// Every request so far whose output differs from the document: another family,
    /// another instance or a synthesized style, each outcome once, in the order they
    /// were first resolved.
    pub fn substitutions(&self) -> &[Resolution] {
        &self.substitutions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestFont;

    fn book(fonts: &[(TestFont, FontOrigin)]) -> FontBook {
        let mut book = FontBook::new();
        for (font, origin) in fonts {
            book.add_bytes(font.build(), *origin).unwrap();
        }
        book
    }

    /// A request of a caller that draws missing characters in other fonts, as the layout
    /// engine does.
    fn by_character(family: &str) -> FontRequest {
        FontRequest::new(family).character_fallback(true)
    }

    fn system(font: TestFont) -> (TestFont, FontOrigin) {
        (font, FontOrigin::System)
    }

    fn resolved<'a>(book: &'a FontBook, request: &FontRequest) -> (&'a FaceInfo, Resolution) {
        let resolution = book.resolve(request);
        let face = book.face(resolution.face().unwrap()).unwrap();
        (face, resolution)
    }

    #[test]
    fn finds_a_family_without_regard_to_case() {
        let book = book(&[system(TestFont::new("Test Sans"))]);
        let (face, resolution) = resolved(&book, &FontRequest::new(" test SANS "));
        assert_eq!(face.names().family(), Some("Test Sans"));
        assert_eq!(resolution.kind(), ResolutionKind::Exact);
        assert!(!resolution.is_substitution());
    }

    #[test]
    fn legacy_family_names_are_families_of_their_own() {
        // As in Office: "Calibri Light" is its own family, typographically "Calibri".
        let book = book(&[
            system(
                TestFont::new("Test Sans Light")
                    .typographic("Test Sans", "Light")
                    .style("Regular", 300, false),
            ),
            system(TestFont::new("Test Sans")),
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
        ]);
        let (face, _) = resolved(&book, &FontRequest::new("Test Sans Light"));
        assert_eq!(face.weight(), 300);
        let (face, _) = resolved(&book, &FontRequest::new("Test Sans"));
        assert_eq!(face.weight(), 400);
        let (face, resolution) = resolved(&book, &FontRequest::new("Test Sans").bold(true));
        assert_eq!(face.weight(), 700);
        assert!(!resolution.synthetic_bold());
    }

    #[test]
    fn other_names_match_but_are_reported() {
        // Only "Test Sans Semibold" is installed: Word would not find "Test Sans".
        let book = book(&[
            system(
                TestFont::new("Test Sans Semibold")
                    .typographic("Test Sans", "Semibold")
                    .style("Regular", 600, false),
            ),
            system(TestFont::new("Test Serif").style("Bold", 700, false)),
        ]);
        let (face, resolution) = resolved(&book, &FontRequest::new("Test Sans"));
        assert_eq!(face.weight(), 600);
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
        assert!(resolution.is_substitution());
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" → \"Test Sans Semibold\" (no family of that name; matched by \
             typographic family name)"
        );
        let (face, resolution) = resolved(&book, &FontRequest::new("Test Serif Bold"));
        assert_eq!(face.names().family(), Some("Test Serif"));
        assert!(resolution.to_string().ends_with("matched by full name)"));
        let (_, resolution) = resolved(&book, &FontRequest::new("TestSansSemibold-Regular"));
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
        assert!(
            resolution
                .to_string()
                .ends_with("matched by PostScript name)")
        );
    }

    #[test]
    fn only_a_substitute_of_a_font_word_writes_with_its_typographic_ascent_takes_it() {
        let book = book(&[
            system(TestFont::new("Carlito")),
            system(TestFont::new("Liberation Sans")),
        ]);
        // Carlito for Calibri, by the reference of `E-spacing-condensed`.
        let calibri = book.resolve(&FontRequest::new("Calibri").bold(true));
        assert_eq!(calibri.kind(), ResolutionKind::MetricCompatible);
        assert!(calibri.typographic_ascent());
        // Carlito as itself, another pair's substitute, and a family that only starts
        // like Calibri (not in the book, so a fallback) do not.
        assert!(
            !book
                .resolve(&FontRequest::new("Carlito"))
                .typographic_ascent()
        );
        let arial = book.resolve(&FontRequest::new("Arial"));
        assert_eq!(arial.kind(), ResolutionKind::MetricCompatible);
        assert!(!arial.typographic_ascent());
        assert!(
            !book
                .resolve(&FontRequest::new("Calibri Light"))
                .typographic_ascent()
        );
    }

    #[test]
    fn a_stand_in_takes_the_line_height_word_shows_for_the_font_it_replaces() {
        let fonts = book(&[
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Liberation Sans")),
        ]);
        let georgia = fonts.resolve(&by_character("Georgia").bold(true));
        assert_eq!(georgia.kind(), ResolutionKind::Fallback);
        assert_eq!(georgia.line_height(), Some(11361));
        assert_eq!(georgia.line_baseline(), Some(9180));
        assert_eq!(
            georgia.to_string(),
            "\"Georgia\" bold → \"Liberation Serif\" (fallback; metric-compatible substitute \
             \"Gelasio\" is not installed) with synthetic bold, \
             the text it draws on lines as high as those of \"Georgia\", with the same baseline"
        );
        // The report names no baseline where only the height was measured.
        let height_only = Resolution {
            line_height: Some(&MeasuredLine {
                key: "georgia",
                family: "Georgia",
                height: 11361,
                baseline: None,
                native_key: None,
            }),
            ..georgia
        };
        assert_eq!(height_only.line_height(), Some(11361));
        assert_eq!(height_only.line_baseline(), None);
        assert!(
            height_only
                .to_string()
                .ends_with(", the text it draws on lines as high as those of \"Georgia\"")
        );
        // Whatever the document gives as Georgia's other name, Word has Georgia.
        let request = by_character("Georgia").alternative("Arial");
        let georgia = fonts.resolve(&request);
        assert_eq!(georgia.family(), Some("Liberation Sans"));
        assert_eq!(georgia.line_height(), Some(11361));
        // Georgia as the other name of a font nothing is known of, but not of one Word has.
        let request = by_character("Nowhere Serif").alternative("Georgia");
        let other = fonts.resolve(&request);
        assert_eq!(other.line_height(), Some(11361));
        assert!(
            other
                .to_string()
                .ends_with("as high as those of \"Georgia\", with the same baseline")
        );
        let known = fonts.resolve(&by_character("Rockwell").alternative("Georgia"));
        assert_eq!(known.kind(), ResolutionKind::Fallback);
        assert_eq!(known.line_height(), None);
        // One whose lines were measured has its own, whatever font there is for the other name.
        let measured = fonts.resolve(&by_character("Verdana").alternative("Georgia"));
        assert_eq!(measured.line_height(), Some(12152));
        // A metric-compatible substitute and a font without a measured height keep theirs.
        for family in ["Arial", "Liberation Serif", "Nowhere Serif"] {
            let resolution = fonts.resolve(&by_character(family));
            assert_eq!(resolution.line_height(), None, "{family}");
            assert_eq!(resolution.line_baseline(), None, "{family}");
            assert!(!resolution.to_string().contains("lines"), "{resolution}");
        }
        // Georgia itself, under its own name and as another font's other name.
        let fonts = book(&[system(TestFont::new("Georgia"))]);
        let request = by_character("Nowhere Serif").alternative("Georgia");
        for request in [by_character("Georgia"), request] {
            let resolution = fonts.resolve(&request);
            assert_eq!(resolution.family(), Some("Georgia"));
            assert_eq!(resolution.line_height(), None);
        }
    }

    #[test]
    fn the_lines_of_an_east_asian_font_are_told_from_others() {
        static LATIN: MeasuredLine = MeasuredLine::new("latin", "Latin", 11500, 9000);
        static EAST_ASIAN: MeasuredLine = MeasuredLine {
            native_key: Some("\u{5B8B}\u{4F53}"),
            ..MeasuredLine::new("east asian", "East Asian", 13000, 10000)
        };
        for (line_height, east_asian) in [
            (None, false),
            (Some(&LATIN), false),
            (Some(&EAST_ASIAN), true),
        ] {
            let request = by_character("Nowhere");
            let resolution = Resolution {
                line_height,
                ..Resolution::new(&request, None, ResolutionKind::Fallback)
            };
            assert_eq!(
                resolution.line_is_east_asian(),
                east_asian,
                "{line_height:?}"
            );
        }
    }

    #[test]
    fn a_font_word_has_is_not_on_the_lines_of_its_other_name() {
        let sans = || system(TestFont::new("Liberation Sans"));
        let serif = || system(TestFont::new("Liberation Serif"));
        // Without a substitute for Georgia and with one.
        let gelasio = system(TestFont::new("Gelasio"));
        let fonts = [book(&[sans(), serif()]), book(&[sans(), serif(), gelasio])];
        for (index, family) in EAST_ASIAN_FAMILIES.iter().enumerate() {
            assert_eq!(*family, name_key(family));
            assert!(!EAST_ASIAN_FAMILIES[..index].contains(family), "{family}");
            assert_eq!(known_generic(family), None, "{family}");
        }
        // The two whose lines are the common ones, some that nobody measured, and a weight.
        let named = [
            "SimSun",
            "宋体",
            "MS Gothic",
            "ＭＳ ゴシック",
            "PMingLiU",
            "MS Mincho",
            "Batang",
            "Yu Mincho Demibold",
        ];
        for family in named.iter().chain(&EAST_ASIAN_FAMILIES) {
            for other in ["Microsoft YaHei", "Microsoft JhengHei", "Georgia"] {
                let request = by_character(family).alternative(other);
                for fonts in &fonts {
                    let resolution = fonts.resolve(&request);
                    let own = measured_line_height(&name_key(family), &request);
                    let line_height = own.map(|line| line.height);
                    assert_eq!(resolution.line_height(), line_height, "{resolution}");
                }
            }
        }
        // The lines of its own come first, also for a font of no known kind such as Wingdings,
        // and a font Word lacks is on those of its other name.
        for (family, other, height) in [
            ("Yu Gothic Light", "Malgun Gothic", 16729),
            ("맑은 고딕", "Microsoft YaHei", 17296),
            ("Wingdings", "Georgia", 11100),
            ("Absent Song", "Microsoft YaHei", 17150),
        ] {
            let request = by_character(family).alternative(other);
            for fonts in &fonts {
                let resolution = fonts.resolve(&request);
                assert_eq!(resolution.line_height(), Some(height), "{resolution}");
            }
        }
    }

    #[test]
    fn every_measured_font_has_its_own_lines_unless_it_or_its_twin_is_there() {
        let fallbacks = ["DejaVu Sans", "DejaVu Serif", "DejaVu Sans Mono"];
        let without = book(&fallbacks.map(|name| system(TestFont::new(name))));
        let twins = [
            "Carlito",
            "Liberation Sans",
            "Liberation Serif",
            "Liberation Mono",
        ];
        let with_twins = book(&twins.map(|name| system(TestFont::new(name))));
        for line in &LINE_HEIGHTS {
            let family = line.family;
            assert_eq!(line.key, name_key(family));
            // Under its names, each of one font only, and as the other name of a font nothing
            // is known of.
            let mut requests = Vec::new();
            for name in std::iter::once(family).chain(line.native_key) {
                let key = name_key(name);
                let named = LINE_HEIGHTS.iter().filter(|other| {
                    other.key == key || other.native_key.is_some_and(|native| native == key)
                });
                assert_eq!(named.count(), 1, "{name}");
                requests.push(by_character(name));
                requests.push(by_character("Nowhere").alternative(name));
            }
            for request in requests {
                let resolution = without.resolve(&request);
                assert_eq!(resolution.kind(), ResolutionKind::Fallback, "{resolution}");
                let lines = (resolution.line_height(), resolution.line_baseline());
                assert_eq!(lines, (Some(line.height), line.baseline), "{resolution}");
                let east_asian = line.native_key.is_some();
                assert_eq!(resolution.line_is_east_asian(), east_asian, "{resolution}");
                let reported = format!(
                    ", the text it draws on lines as high as those of \"{family}\", with the \
                     same baseline"
                );
                assert!(resolution.to_string().ends_with(&reported), "{resolution}");
                // A substitute with the same metrics has the lines from its own tables.
                let has_twin = METRIC_COMPATIBLE
                    .iter()
                    .any(|(name, _, _)| *name == line.key);
                let resolution = with_twins.resolve(&request);
                assert_eq!(resolution.line_height().is_none(), has_twin, "{resolution}");
            }
            // A caller that sets its text in one font does not take the height.
            let one_font = without.resolve(&FontRequest::new(family));
            assert_eq!(one_font.line_height(), None, "{family}");
            // The font itself.
            let there = book(&[system(TestFont::new(family))]);
            let resolution = there.resolve(&by_character(family));
            assert_eq!(resolution.kind(), ResolutionKind::Exact, "{family}");
            assert_eq!(resolution.line_height(), None, "{family}");
        }
        // A font of a known design whose lines were not measured does not take those of its
        // other name, whether the font for that is a fallback or stands in for it.
        for free in ["Liberation Serif", "Gelasio"] {
            let fonts = book(&[system(TestFont::new(free))]);
            let resolution = fonts.resolve(&by_character("Rockwell").alternative("Georgia"));
            assert_eq!(resolution.family(), Some(free), "{resolution}");
            assert_eq!(resolution.line_height(), None, "{resolution}");
        }
        // The names Windows maps to one of them.
        for (alias, height) in [("Tahoma Armenian", 12070), ("Times", 11500)] {
            let resolution = without.resolve(&by_character(alias));
            assert_eq!(resolution.line_height(), Some(height), "{alias}");
        }
    }

    #[test]
    fn windows_aliases_are_the_same_font() {
        let book = book(&[
            system(TestFont::new("Times New Roman")),
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Mono")),
        ]);
        for name in ["Times", "Times New Roman CYR", "times new roman ce"] {
            let resolution = book.resolve(&FontRequest::new(name));
            assert_eq!(resolution.kind(), ResolutionKind::Alias, "{name}");
            assert_eq!(resolution.family(), Some("Times New Roman"), "{name}");
            assert!(!resolution.is_substitution(), "{name}");
        }
        // Without the alias target, its metric-compatible substitute.
        let resolution = book.resolve(&FontRequest::new("Arial CYR"));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert_eq!(resolution.family(), Some("Liberation Sans"));
        // A known family name gives its generic family to the fallback.
        let resolution = book.resolve(&FontRequest::new("Courier"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(resolution.family(), Some("Liberation Mono"));
    }

    #[test]
    fn named_instances_of_variable_fonts_are_recognized() {
        let axes = [
            (b"wght", 300.0, 400.0, 700.0),
            (b"wdth", 75.0, 100.0, 100.0),
        ];
        let instances: [(u16, &[f64]); 4] = [
            (256, &[400.0, 100.0]),
            (257, &[600.0, 100.0]),
            (258, &[700.0, 100.0]),
            (259, &[300.0, 75.0]),
        ];
        let variable = TestFont::new("Test Var")
            .name_record(256, "Regular")
            .name_record(257, "SemiBold")
            .name_record(258, "Bold")
            .name_record(259, "Light Condensed")
            .with_table(b"fvar", crate::testing::fvar(&axes, &instances));
        let book = book(&[system(variable)]);
        let resolution = book.resolve(&FontRequest::new("Test Var SemiBold"));
        assert_eq!(resolution.kind(), ResolutionKind::VariableInstance);
        assert_eq!(resolution.variable_instance(), Some("SemiBold"));
        assert!(resolution.is_substitution());
        assert_eq!(
            resolution.to_string(),
            "\"Test Var SemiBold\" → \"Test Var\" (named instance \"SemiBold\" of a variable \
             font; its default instance is used)"
        );
        // Word's names put the words in either order.
        for name in ["Test Var Light Condensed", "test var condensed light"] {
            let resolution = book.resolve(&FontRequest::new(name));
            assert_eq!(
                resolution.variable_instance(),
                Some("Light Condensed"),
                "{name}"
            );
        }
        // By the other name of a family too, where the report still says it.
        let resolution =
            book.resolve(&FontRequest::new("Unknown").alternative("Test Var SemiBold"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(resolution.variable_instance(), Some("SemiBold"));
        assert_eq!(
            resolution.to_string(),
            "\"Unknown\" → \"Test Var\" (fallback; the document gives \"Test Var SemiBold\" as \
             the font's other name, which is the named instance \"SemiBold\" of a variable font; \
             its default instance is used)"
        );
        // Style words belong to the style, not to an instance name.
        assert_ne!(
            book.resolve(&FontRequest::new("Test Var Bold")).kind(),
            ResolutionKind::VariableInstance
        );
        assert_eq!(
            book.resolve(&FontRequest::new("Test Var")).kind(),
            ResolutionKind::Exact
        );
    }

    #[test]
    fn localized_family_names_match() {
        let book = book(&[system(
            TestFont::new("SimTest").localized_family(0x0804, "测试宋体"),
        )]);
        let (face, _) = resolved(&book, &FontRequest::new("测试宋体"));
        assert_eq!(face.names().family(), Some("SimTest"));
    }

    #[test]
    fn synthesizes_missing_styles() {
        let book = book(&[system(TestFont::new("Test Sans"))]);
        let resolution = book.resolve(&FontRequest::new("Test Sans").bold(true).italic(true));
        assert_eq!(resolution.kind(), ResolutionKind::Exact);
        assert!(resolution.synthetic_bold());
        assert!(resolution.synthetic_italic());
        assert!(resolution.is_substitution());
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" bold italic → \"Test Sans\" with synthetic bold and italic"
        );
        let resolution = book.resolve(&FontRequest::new("Test Sans").italic(true));
        assert!(resolution.synthetic_italic());
        assert!(!resolution.synthetic_bold());
        assert!(resolution.is_substitution());
    }

    #[test]
    fn italic_text_slants_the_face_of_its_weight_rather_than_take_another_weight() {
        // Noto Sans of `E-italic-missing`: Regular, Bold and Bold Italic, no Italic. Word
        // draws italic text in Regular slanted, and bold italic text in Bold Italic.
        let no_italic = book(&[
            system(TestFont::new("Test Sans")),
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
            system(TestFont::new("Test Sans").style("Bold Italic", 700, true)),
        ]);
        let (face, resolution) = resolved(&no_italic, &FontRequest::new("Test Sans").italic(true));
        assert_eq!((face.weight(), face.is_italic()), (400, false));
        assert!(resolution.synthetic_italic());
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" italic → \"Test Sans\" with synthetic italic"
        );
        let request = FontRequest::new("Test Sans").bold(true).italic(true);
        let (face, resolution) = resolved(&no_italic, &request);
        assert_eq!((face.weight(), face.is_italic()), (700, true));
        assert!(!resolution.is_substitution());
        // A family with an Italic face uses it, added after the upright one.
        let with_italic = book(&[
            system(TestFont::new("Test Sans")),
            system(TestFont::new("Test Sans").style("Bold Italic", 700, true)),
            system(TestFont::new("Test Sans").style("Italic", 400, true)),
        ]);
        let (face, resolution) =
            resolved(&with_italic, &FontRequest::new("Test Sans").italic(true));
        assert_eq!((face.weight(), face.is_italic()), (400, true));
        assert!(!resolution.is_substitution());
    }

    #[test]
    fn reports_a_bold_face_for_regular_text() {
        // Only a bold face: regular text comes out bold, and the report says so.
        let bold = book(&[system(TestFont::new("Test Sans").style("Bold", 700, false))]);
        let resolution = bold.resolve(&FontRequest::new("Test Sans"));
        assert_eq!(resolution.kind(), ResolutionKind::Exact);
        assert!(resolution.unrequested_bold());
        assert!(resolution.is_substitution());
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" → \"Test Sans\", in bold: the family has no regular face installed"
        );
        let resolution = bold.resolve(&FontRequest::new("Test Sans").italic(true));
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" italic → \"Test Sans\" with synthetic italic, in bold: the family has \
             no regular face installed"
        );
        // An Italic face is not a regular one: regular text still gets the Bold face.
        let bold_and_italic = book(&[
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
            system(TestFont::new("Test Sans").style("Italic", 400, true)),
        ]);
        assert!(
            bold_and_italic
                .resolve(&FontRequest::new("Test Sans"))
                .unrequested_bold()
        );
        let resolution = bold.resolve(&FontRequest::new("Test Sans").bold(true));
        assert!(!resolution.unrequested_bold());
        assert!(!resolution.is_substitution());
        // By the style bits, not the weight: a heavy family of its own is regular.
        let black = book(&[system(TestFont::new("Test Black").weight_class(900))]);
        let resolution = black.resolve(&FontRequest::new("Test Black"));
        assert_eq!(
            resolution.face().map(|id| black.face(id).unwrap().weight()),
            Some(900)
        );
        assert!(!resolution.is_substitution());
        // Either bit makes a face bold: fsSelection alone, macStyle alone, and macStyle
        // in a face without an OS/2 table.
        let selection = book(&[system(
            TestFont::new("Test Sans")
                .style("Bold", 700, false)
                .mac_style(0),
        )]);
        let mac = book(&[system(
            TestFont::new("Test Sans")
                .style("Bold", 400, false)
                .mac_style(1),
        )]);
        let no_os2 = book(&[system(
            TestFont::new("Test Sans")
                .style("Bold", 700, false)
                .without_table(b"OS/2"),
        )]);
        for book in [selection, mac, no_os2] {
            assert!(
                book.resolve(&FontRequest::new("Test Sans"))
                    .unrequested_bold()
            );
        }
        let no_os2_regular = book(&[system(
            TestFont::new("Test Sans")
                .style("Bold", 700, false)
                .mac_style(0)
                .without_table(b"OS/2"),
        )]);
        assert!(
            !no_os2_regular
                .resolve(&FontRequest::new("Test Sans"))
                .unrequested_bold()
        );
        // Without a subfamily name, the bits decide.
        let unnamed = book(&[system(
            TestFont::new("Test Sans")
                .style("Bold", 700, false)
                .with_table(
                    b"name",
                    crate::testing::name_table(&[(3, 1, 0x409, 1, "Test Sans")]),
                ),
        )]);
        assert!(
            unnamed
                .resolve(&FontRequest::new("Test Sans"))
                .unrequested_bold()
        );
        // Bits that say bold in a face whose subfamily is Regular, a family of its own.
        let semibold = book(&[system(
            TestFont::new("Test Sans UI Semibold").style("Regular", 600, false),
        )]);
        assert!(
            !semibold
                .resolve(&FontRequest::new("Test Sans UI Semibold"))
                .is_substitution()
        );
        // An italic face is not reported for upright text: an italic family of its own
        // cannot be told from an italic face whose upright one is missing.
        let italic = book(&[system(
            TestFont::new("Test Sans").style("Italic", 400, true),
        )]);
        assert!(
            !italic
                .resolve(&FontRequest::new("Test Sans"))
                .is_substitution()
        );
    }

    #[test]
    fn reports_a_bold_italic_face_for_italic_text() {
        // The case of issue #82's title: a family of Bold and Bold Italic only. Italic
        // text takes Bold Italic, whose slant is real, and the report says it is bold.
        let bold_italic = book(&[
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
            system(TestFont::new("Test Sans").style("Bold Italic", 700, true)),
        ]);
        let (face, resolution) =
            resolved(&bold_italic, &FontRequest::new("Test Sans").italic(true));
        assert_eq!((face.weight(), face.is_italic()), (700, true));
        assert!(resolution.unrequested_bold());
        assert_eq!(
            resolution.to_string(),
            "\"Test Sans\" italic → \"Test Sans\", in bold: the family has no regular face \
             installed"
        );
        // Subfamily names that say bold in other words.
        for subfamily in ["SemiBold", "Demibold", "ExtraBold Italic"] {
            let italic = subfamily.ends_with("Italic");
            let named = book(&[system(
                TestFont::new("Test Sans").style(subfamily, 600, italic),
            )]);
            let request = FontRequest::new("Test Sans").italic(italic);
            assert!(named.resolve(&request).unrequested_bold(), "{subfamily}");
        }
    }

    #[test]
    fn a_face_named_by_its_full_name_is_not_reported_as_bolder() {
        let named = book(&[system(
            TestFont::new("Test Serif").style("Bold", 700, false),
        )]);
        let resolution = named.resolve(&FontRequest::new("Test Serif Bold"));
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
        assert!(!resolution.unrequested_bold());
        let resolution = named.resolve(&FontRequest::new("TestSerif-Bold"));
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
        assert!(!resolution.unrequested_bold());
        // A typographic family names the family, not the face.
        let typographic = book(&[system(
            TestFont::new("Test Serif Display")
                .typographic("Test Serif Family", "Bold")
                .style("Bold", 700, false),
        )]);
        let resolution = typographic.resolve(&FontRequest::new("Test Serif Family"));
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
        assert!(resolution.unrequested_bold());
    }

    #[test]
    fn a_substitute_bolder_than_requested_is_reported_as_such() {
        // A "Carlito" request in a book with only Calibri Bold (here a family named so).
        let calibri_bold = book(&[system(TestFont::new("Calibri").style("Bold", 700, false))]);
        let resolution = calibri_bold.resolve(&FontRequest::new("Carlito"));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert!(resolution.unrequested_bold());
        assert_eq!(
            resolution.to_string(),
            "\"Carlito\" → \"Calibri\" (metric-compatible substitute), in bold: the family has \
             no regular face installed"
        );
    }

    #[test]
    fn faces_from_600_count_as_bold() {
        let book = book(&[
            system(TestFont::new("Test Semi").style("SemiBold", 600, false)),
            system(TestFont::new("Test Medium").style("Medium", 500, false)),
        ]);
        let request = |family| FontRequest::new(family).bold(true);
        assert!(!book.resolve(&request("Test Semi")).synthetic_bold());
        assert!(book.resolve(&request("Test Medium")).synthetic_bold());
    }

    #[test]
    fn regular_text_takes_the_weight_closest_to_400() {
        let book = book(&[
            system(TestFont::new("Test Sans").style("Light", 300, false)),
            system(TestFont::new("Test Sans")),
            system(TestFont::new("Test Sans").style("Medium", 500, false)),
        ]);
        let (face, _) = resolved(&book, &FontRequest::new("Test Sans"));
        assert_eq!(face.weight(), 400);
    }

    #[test]
    fn upright_text_prefers_upright_faces() {
        let book = book(&[
            system(TestFont::new("Test Sans").style("Italic", 400, true)),
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
        ]);
        let (face, resolution) = resolved(&book, &FontRequest::new("Test Sans"));
        assert!(!face.is_italic());
        assert_eq!(face.weight(), 700);
        assert!(!resolution.synthetic_italic());
    }

    #[test]
    fn document_fonts_win_ties_but_not_over_a_better_style() {
        let book = book(&[
            system(TestFont::new("Test Sans")),
            system(TestFont::new("Test Sans").style("Bold", 700, false)),
            (TestFont::new("Test Sans"), FontOrigin::Document),
        ]);
        let (face, _) = resolved(&book, &FontRequest::new("Test Sans"));
        assert_eq!(face.origin(), FontOrigin::Document);
        let (face, _) = resolved(&book, &FontRequest::new("Test Sans").bold(true));
        assert_eq!(face.origin(), FontOrigin::System);
        assert_eq!(face.weight(), 700);
    }

    #[test]
    fn substitutes_metric_compatible_fonts() {
        let book = book(&[
            system(TestFont::new("Carlito")),
            system(TestFont::new("Carlito").style("Bold", 700, false)),
            system(TestFont::new("Liberation Sans")),
        ]);
        let resolution = book.resolve(&FontRequest::new("Calibri").bold(true));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert_eq!(resolution.family(), Some("Carlito"));
        assert!(!resolution.synthetic_bold());
        assert_eq!(
            resolution.to_string(),
            "\"Calibri\" bold → \"Carlito\" (metric-compatible substitute)"
        );
    }

    #[test]
    fn every_metric_compatible_pair_is_measured_against_word() {
        // tests/metric_compatible.rs measures these pairs: a new one needs its Microsoft
        // font in a Word reference render and its free font in tests/fonts there first.
        let measured = ["calibri", "arial", "times new roman", "courier new"];
        assert_eq!(METRIC_COMPATIBLE.map(|(family, _, _)| family), measured);
        assert_eq!(SAME_WIDTHS.map(|(family, _, _)| family), ["georgia"]);
        // One of the same widths lays out as the Microsoft font only on lines of its height.
        for (family, _, _) in SAME_WIDTHS {
            let line = measured_line_height(family, &by_character(family));
            assert!(line.is_some(), "{family}");
        }
    }

    #[test]
    fn a_font_of_the_same_widths_stands_in_on_the_other_s_lines_one_way_only() {
        let fonts = book(&[system(TestFont::new("Gelasio"))]);
        let georgia = fonts.resolve(&by_character("Georgia"));
        assert_eq!(georgia.kind(), ResolutionKind::MetricCompatible);
        assert_eq!(georgia.line_height(), Some(11361));
        assert_eq!(
            georgia.to_string(),
            "\"Georgia\" → \"Gelasio\" (metric-compatible substitute), \
             the text it draws on lines as high as those of \"Georgia\", with the same baseline"
        );
        // As the other name of a font nothing is known of, too.
        let other = fonts.resolve(&by_character("Nowhere Serif").alternative("Georgia"));
        assert_eq!(other.family(), Some("Gelasio"));
        assert_eq!(other.line_height(), Some(11361));
        // Gelasio itself keeps its own lines, and Georgia, whose lines are lower, is only
        // like it.
        let gelasio = fonts.resolve(&by_character("Gelasio"));
        assert_eq!(gelasio.kind(), ResolutionKind::Exact);
        assert_eq!(gelasio.line_height(), None);
        let fonts = book(&[system(TestFont::new("Georgia"))]);
        let gelasio = fonts.resolve(&by_character("Gelasio"));
        assert_eq!(gelasio.family(), Some("Georgia"));
        assert_eq!(gelasio.kind(), ResolutionKind::Fallback);
        assert_eq!(gelasio.line_height(), None);
        assert!(
            gelasio.to_string().contains("of similar design"),
            "{gelasio}"
        );
    }

    #[test]
    fn a_font_with_fewer_characters_stands_in_only_where_others_draw_the_rest() {
        let fonts = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Gelasio")),
        ]);
        let named = |name: &str| FontRequest::new("Nowhere").alternative(name);
        // A caller that sets all its text in one font gets one with all the letters, and is
        // told neither to install Gelasio nor of a line height.
        let resolution = fonts.resolve(&FontRequest::new("Georgia"));
        assert_eq!(resolution.uninstalled_substitute(), None);
        assert_eq!(
            resolution.to_string(),
            "\"Georgia\" → \"Liberation Serif\" (fallback; not installed)"
        );
        for (request, by_character) in [
            (FontRequest::new("Georgia"), "Gelasio"),
            (named("Georgia"), "Gelasio"),
        ] {
            let one_font = fonts.resolve(&request);
            assert_eq!(one_font.family(), Some("Liberation Serif"), "{request:?}");
            assert_eq!(one_font.line_height(), None, "{request:?}");
            let resolution = fonts.resolve(&request.character_fallback(true));
            assert_eq!(resolution.family(), Some(by_character), "{resolution}");
            assert_eq!(resolution.line_height(), Some(11361), "{resolution}");
        }
        // The other way round too: whether Georgia has all of Gelasio's characters is not
        // known.
        let georgia = book(&[
            system(TestFont::new("Georgia")),
            system(TestFont::new("Liberation Serif")),
        ]);
        let gelasio = FontRequest::new("Gelasio");
        assert_eq!(georgia.resolve(&gelasio).family(), Some("Liberation Serif"));
        // The other pairs are the same for both callers.
        let twins = book(&[
            system(TestFont::new("Carlito")),
            system(TestFont::new("Caladea")),
            system(TestFont::new("Times New Roman")),
        ]);
        // Caladea alone has other lines than the font it stands in for.
        let cambria =
            ", the text it draws on lines as high as those of \"Cambria\", with the same baseline";
        for (family, lines) in [
            ("Calibri", ""),
            ("Cambria", cambria),
            ("Liberation Serif", ""),
        ] {
            let one_font = twins.resolve(&FontRequest::new(family));
            let other = twins.resolve(&by_character(family));
            assert_eq!(one_font.face(), other.face(), "{family}");
            assert_eq!(one_font.kind(), other.kind(), "{family}");
            assert_eq!(format!("{one_font}{lines}"), other.to_string(), "{family}");
        }
        // One resolver keeps the two requests apart, and its report has both.
        let mut resolver = FontResolver::new(&fonts);
        for (request, family) in [
            (by_character("Georgia"), "Gelasio"),
            (FontRequest::new("Georgia"), "Liberation Serif"),
        ] {
            assert_eq!(resolver.resolve(&request).family(), Some(family));
        }
        assert_eq!(resolver.substitutions().len(), 2);
        // So it does where both lead to one face, on lines of another height.
        let serif = book_with_serif_and_sans();
        let mut resolver = FontResolver::new(&serif);
        resolver.resolve(&FontRequest::new("Georgia"));
        resolver.resolve(&by_character("Georgia"));
        let heights: Vec<_> = resolver
            .substitutions()
            .iter()
            .map(Resolution::line_height)
            .collect();
        assert_eq!(heights, [None, Some(11361)]);
    }

    #[test]
    fn falls_back_when_the_substitute_is_not_installed() {
        let book = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
        ]);
        let resolution = book.resolve(&FontRequest::new("Calibri"));
        assert_eq!(resolution.family(), Some("Liberation Sans"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(resolution.uninstalled_substitute(), Some("Carlito"));
        assert_eq!(resolution.uninstalled_similar_design(), None);
        assert_eq!(
            resolution.to_string(),
            "\"Calibri\" → \"Liberation Sans\" (fallback; metric-compatible substitute \
             \"Carlito\" is not installed)"
        );
        // Cambria has no metric-compatible substitute; the report names the font of
        // similar design to install.
        let resolution = book.resolve(&FontRequest::new("Cambria"));
        assert_eq!(
            resolution.family(),
            Some("Liberation Serif"),
            "Cambria is a serif"
        );
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(resolution.uninstalled_substitute(), None);
        assert_eq!(resolution.uninstalled_similar_design(), Some("Caladea"));
        assert_eq!(
            resolution.to_string(),
            "\"Cambria\" → \"Liberation Serif\" (fallback; \"Caladea\", of similar design, is \
             not installed)"
        );
        let resolution = book.resolve(&FontRequest::new("Garamond").generic(GenericFamily::Serif));
        assert_eq!(resolution.family(), Some("Liberation Serif"));
        assert_eq!(
            resolution.to_string(),
            "\"Garamond\" → \"Liberation Serif\" (fallback; not installed)"
        );
    }

    #[test]
    fn a_font_of_similar_design_is_a_fallback() {
        // Caladea looks like Cambria but does not lay out like it: see METRIC_COMPATIBLE.
        let book = book(&[
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Caladea")),
            system(TestFont::new("Caladea").style("Bold", 700, false)),
        ]);
        let resolution = book.resolve(&FontRequest::new("Cambria").bold(true));
        assert_eq!(resolution.family(), Some("Caladea"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert!(!resolution.synthetic_bold());
        assert!(resolution.is_substitution());
        assert_eq!(resolution.uninstalled_substitute(), None);
        assert_eq!(resolution.uninstalled_similar_design(), None);
        assert_eq!(
            resolution.to_string(),
            "\"Cambria\" bold → \"Caladea\" (fallback of similar design; it is not \
             metric-compatible, so text may lay out differently than in Word)"
        );
        // The generic family of the request does not outrank the closer design.
        let resolution =
            book.resolve(&FontRequest::new("cambria").generic(GenericFamily::SansSerif));
        assert_eq!(resolution.family(), Some("Caladea"));
        // Caladea stands in for Cambria only.
        let resolution = book.resolve(&FontRequest::new("Garamond").generic(GenericFamily::Serif));
        assert_eq!(resolution.family(), Some("Liberation Serif"));
    }

    #[test]
    fn a_missing_family_takes_the_font_of_its_alternative_name() {
        let fonts = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Carlito")),
            system(TestFont::new("Test Sans")),
        ]);
        let request = |family: &str| FontRequest::new(family).generic(GenericFamily::SansSerif);
        let resolution = fonts.resolve(&request("Unknown").alternative(" TEST sans"));
        assert_eq!(resolution.family(), Some("Test Sans"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(resolution.alternative(), Some(" TEST sans"));
        assert!(!resolution.typographic_ascent());
        // The substitute of the other name counts as that font, before a fallback, and is
        // written in the PDF as it is where the document names Calibri itself.
        let resolution = fonts.resolve(&request("Public Sans").bold(true).alternative("Calibri"));
        assert_eq!(resolution.family(), Some("Carlito"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert!(resolution.typographic_ascent());
        assert!(resolution.synthetic_bold());
        assert!(resolution.is_substitution());
        assert_eq!(
            resolution.to_string(),
            "\"Public Sans\" bold → \"Carlito\" (fallback; the document gives \"Calibri\" as the \
             font's other name) with synthetic bold"
        );
        // An installed family, and one with an installed substitute, do not need it.
        for (family, kind) in [
            ("Test Sans", ResolutionKind::Exact),
            ("Times New Roman", ResolutionKind::MetricCompatible),
        ] {
            let resolution = fonts.resolve(&request(family).alternative("Carlito"));
            assert_eq!(resolution.kind(), kind, "{family}");
            assert_eq!(resolution.alternative(), None, "{family}");
        }
        // A name no font has, the family itself again and an empty name lead nowhere.
        for other in ["Unknown Too", "unknown", " "] {
            let resolution = fonts.resolve(&request("Unknown").alternative(other));
            assert_eq!(resolution.family(), Some("Liberation Sans"), "{other}");
            assert_eq!(resolution.alternative(), None, "{other}");
            assert_eq!(
                resolution.to_string(),
                "\"Unknown\" → \"Liberation Sans\" (fallback; not installed)"
            );
        }
    }

    #[test]
    fn a_fallback_is_of_the_kind_the_request_or_the_name_gives() {
        let fonts = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Liberation Mono")),
        ]);
        let family = |request: FontRequest| fonts.resolve(&request).family().map(str::to_owned);
        let serif =
            |family: &str| FontRequest::new(family).generic_if_unknown(GenericFamily::Serif);
        assert_eq!(
            family(FontRequest::new("Unknown")).as_deref(),
            Some("Liberation Sans")
        );
        assert_eq!(
            family(serif("Unknown")).as_deref(),
            Some("Liberation Serif")
        );
        // What is known of the name outranks it, and what the request says outranks both.
        for (name, expected) in [
            ("Verdana", "Liberation Sans"),
            ("DejaVu Sans", "Liberation Sans"),
            ("georgia", "Liberation Serif"),
            ("Consolas", "Liberation Mono"),
        ] {
            assert_eq!(family(serif(name)).as_deref(), Some(expected), "{name}");
            assert_eq!(
                family(FontRequest::new(name)).as_deref(),
                Some(expected),
                "{name}"
            );
            let mono = serif(name).generic(GenericFamily::Monospace);
            assert_eq!(family(mono).as_deref(), Some("Liberation Mono"), "{name}");
            // It counts as the other name of an unknown family too, but not of a known one.
            let other = serif("Unknown").alternative(name);
            assert_eq!(family(other).as_deref(), Some(expected), "{name}");
            let known = serif("Courier").alternative(name);
            assert_eq!(family(known).as_deref(), Some("Liberation Mono"), "{name}");
        }
    }

    #[test]
    fn a_fallback_names_the_free_font_to_install_for_the_alternative_name() {
        let fonts = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
        ]);
        let unknown = |other: &str| {
            let request = FontRequest::new("Public Sans").alternative(other);
            fonts.resolve(&request.generic_if_unknown(GenericFamily::Serif))
        };
        let resolution = unknown("Calibri");
        assert_eq!(resolution.family(), Some("Liberation Sans"));
        assert_eq!(resolution.uninstalled_substitute(), Some("Carlito"));
        assert_eq!(resolution.alternative(), None);
        assert_eq!(
            resolution.to_string(),
            "\"Public Sans\" → \"Liberation Sans\" (fallback; the document gives \"Calibri\" as \
             the font's other name, whose metric-compatible substitute \"Carlito\" is not \
             installed)"
        );
        let resolution = unknown("Cambria");
        assert_eq!(resolution.family(), Some("Liberation Serif"));
        assert_eq!(resolution.uninstalled_similar_design(), Some("Caladea"));
        assert_eq!(
            resolution.to_string(),
            "\"Public Sans\" → \"Liberation Serif\" (fallback; the document gives \"Cambria\" as \
             the font's other name, whose substitute of similar design \"Caladea\" is not \
             installed)"
        );
        // The family's own comes first.
        let resolution = fonts.resolve(&FontRequest::new("Cambria").alternative("Calibri"));
        assert_eq!(resolution.uninstalled_substitute(), None);
        assert_eq!(resolution.uninstalled_similar_design(), Some("Caladea"));
        assert_eq!(
            resolution.to_string(),
            "\"Cambria\" → \"Liberation Serif\" (fallback; \"Caladea\", of similar design, is \
             not installed)"
        );
    }

    #[test]
    fn a_resolver_keeps_requests_apart_that_differ_in_what_they_know_of_the_family() {
        let fonts = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Test Sans")),
        ]);
        let mut resolver = FontResolver::new(&fonts);
        let unknown = FontRequest::new("Unknown");
        for (request, expected) in [
            (unknown.clone(), "Liberation Sans"),
            (
                unknown.clone().generic_if_unknown(GenericFamily::Serif),
                "Liberation Serif",
            ),
            (unknown.alternative("Test Sans"), "Test Sans"),
        ] {
            assert_eq!(resolver.resolve(&request).family(), Some(expected));
        }
        assert_eq!(resolver.substitutions().len(), 3);
    }

    #[test]
    fn a_known_family_falls_back_to_a_font_of_its_kind() {
        let book = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
            system(TestFont::new("Liberation Mono")),
        ]);
        for (family, expected) in [
            ("Arial Rounded MT Bold", Some("Liberation Sans")),
            ("Arial Unicode MS", Some("Liberation Sans")),
            ("Comic Sans MS", Some("Liberation Sans")),
            ("Rockwell", Some("Liberation Serif")),
            ("Goudy Old Style", Some("Liberation Serif")),
            ("Lucida Sans Typewriter", Some("Liberation Mono")),
            // Weights, widths and optical sizes of a family are of its kind.
            ("Source Sans Pro SemiBold", Some("Liberation Sans")),
            ("Segoe UI Variable Small", Some("Liberation Sans")),
            ("Tw Cen MT Condensed Extra Bold", Some("Liberation Sans")),
            ("Arial Black", Some("Liberation Sans")),
            ("Georgia Pro Cond Black", Some("Liberation Serif")),
            ("Sitka Text Semibold", Some("Liberation Serif")),
            ("Cascadia Code Light", Some("Liberation Mono")),
            // Handwriting is of no kind here, whatever its weight, and a word that names no
            // style makes another family.
            ("Segoe Script", None),
            ("Segoe Script Light", None),
            ("Rockwell Hand", None),
            ("Light", None),
        ] {
            // The document's font table gives the design for a family nothing is known of
            // only, so the family's own kind counts against either.
            for (design, of_design) in [
                (GenericFamily::Serif, "Liberation Serif"),
                (GenericFamily::SansSerif, "Liberation Sans"),
            ] {
                let request = FontRequest::new(family).generic_if_unknown(design);
                let expected = expected.unwrap_or(of_design);
                assert_eq!(
                    book.resolve(&request).family(),
                    Some(expected),
                    "{family}, {design:?}"
                );
            }
        }
    }

    #[test]
    fn what_is_known_of_a_family_counts_for_the_names_windows_takes_for_it() {
        // Neither Times New Roman nor its twin is there: a serif font all the same.
        let book = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("DejaVu Serif")),
        ]);
        let resolution = book.resolve(&FontRequest::new("Times New Roman CYR"));
        assert_eq!(resolution.family(), Some("DejaVu Serif"));
    }

    #[test]
    fn a_style_word_after_a_family_with_a_substitute_or_cut_short_hides_no_kind() {
        let generic = |name: &str| Known::of(&name_key(name), false, false).generic;
        for (name, kind) in [
            ("Cambria Bold", Some(GenericFamily::Serif)),
            ("Georgia Bold", Some(GenericFamily::Serif)),
            ("Gelasio Medium", Some(GenericFamily::Serif)),
            ("Caladea Bold", Some(GenericFamily::Serif)),
            ("Calibri Light", Some(GenericFamily::SansSerif)),
            ("Carlito Bold", Some(GenericFamily::SansSerif)),
            ("Courier New Bold", Some(GenericFamily::Monospace)),
            // The first 31 characters of Segoe UI Variable Display Semibold, as Word takes
            // them, and of a name of two style words; not of a word that is none, nor the
            // beginning of a style word before the last word, nor in a longer or a shorter
            // name.
            (
                "Segoe UI Variable Display Semib",
                Some(GenericFamily::SansSerif),
            ),
            (
                "Century Schoolbook Cond Semibol",
                Some(GenericFamily::Serif),
            ),
            ("Segoe UI Variable Display Signs", None),
            ("Segoe UI Variable Disp Semibold", None),
            ("Segoe UI Variable Display Semibo", None),
            ("Segoe UI Semib", None),
        ] {
            assert_eq!(generic(name), kind, "{name}");
        }
        // A request that gives no kind gets a font of that kind.
        let resolution = book_with_serif_and_sans().resolve(&FontRequest::new("Cambria Bold"));
        assert_eq!(resolution.family(), Some("Liberation Serif"));
    }

    #[test]
    fn the_known_families_are_in_one_list_each_and_written_as_they_are_looked_up() {
        let mut seen = std::collections::HashSet::new();
        for (_, names) in KNOWN_FAMILIES {
            assert!(names.is_sorted(), "{names:?}");
        }
        for name in KNOWN_FAMILIES.iter().flat_map(|(_, names)| names.iter()) {
            assert_eq!(*name, name_key(name));
            assert!(seen.insert(*name), "{name} is listed twice");
            assert!(Pair::of(&METRIC_COMPATIBLE, name).is_none(), "{name}");
            assert!(Pair::of(&SAME_WIDTHS, name).is_none(), "{name}");
            assert!(Pair::of(&SIMILAR_DESIGNS, name).is_none(), "{name}");
            // One that follows from another by its style words needs no entry.
            let mut rest = *name;
            while let Some((family, word)) = rest.rsplit_once(' ') {
                if !STYLE_WORDS.contains(&word) {
                    break;
                }
                assert!(listed_generic(family).is_none(), "{name} beside {family}");
                rest = family;
            }
        }
        assert!(STYLE_WORDS.is_sorted(), "{STYLE_WORDS:?}");
    }

    #[test]
    fn a_free_twin_falls_back_to_its_microsoft_counterpart() {
        let book = book(&[
            system(TestFont::new("Calibri")),
            system(TestFont::new("Calibri").style("Bold", 700, false)),
            system(TestFont::new("Times New Roman")),
            system(TestFont::new("Cambria")),
            system(TestFont::new("Liberation Sans")),
        ]);
        let resolution = book.resolve(&FontRequest::new("Carlito").bold(true));
        assert_eq!(resolution.family(), Some("Calibri"));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert!(!resolution.synthetic_bold());
        assert_eq!(
            resolution.to_string(),
            "\"Carlito\" bold → \"Calibri\" (metric-compatible substitute)"
        );
        let resolution = book.resolve(&FontRequest::new("liberation serif"));
        assert_eq!(resolution.family(), Some("Times New Roman"));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        let resolution = book.resolve(&FontRequest::new("Caladea"));
        assert_eq!(resolution.family(), Some("Cambria"));
        assert_eq!(resolution.kind(), ResolutionKind::Fallback);
        assert_eq!(
            resolution.to_string(),
            "\"Caladea\" → \"Cambria\" (fallback of similar design; it is not \
             metric-compatible, so text may lay out differently than in Word)"
        );
        // Neither font of the pair: a fallback of the pair's generic family, and no
        // advice to install the Microsoft font.
        let resolution = book.resolve(&FontRequest::new("Liberation Mono"));
        assert_eq!(resolution.kind(), ResolutionKind::Missing);
        let book = book_with_serif_and_sans();
        for (family, fallback) in [
            ("Caladea", "Liberation Serif"),
            ("Carlito", "Liberation Sans"),
        ] {
            let resolution = book.resolve(&FontRequest::new(family));
            assert_eq!(resolution.family(), Some(fallback), "{family}");
            assert_eq!(resolution.kind(), ResolutionKind::Fallback);
            assert_eq!(resolution.uninstalled_substitute(), None);
            assert_eq!(resolution.uninstalled_similar_design(), None);
            assert_eq!(
                resolution.to_string(),
                format!("\"{family}\" → \"{fallback}\" (fallback; not installed)")
            );
        }
    }

    #[test]
    fn a_free_substitute_is_found_by_any_of_its_names() {
        // Some systems install the styles of a free font as families of their own, here
        // "Carlito Bold", whose typographic family is Carlito: it has Calibri Bold's
        // metrics all the same.
        let book = book(&[system(
            TestFont::new("Carlito Bold")
                .typographic("Carlito", "Bold")
                .style("Regular", 700, false),
        )]);
        let resolution = book.resolve(&FontRequest::new("Calibri").bold(true));
        assert_eq!(resolution.family(), Some("Carlito Bold"));
        assert_eq!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert!(!resolution.synthetic_bold());
    }

    #[test]
    fn a_free_twin_does_not_take_another_microsoft_family() {
        // Calibri Light has the typographic family Calibri but not Calibri's metrics.
        let book = book(&[system(
            TestFont::new("Calibri Light")
                .typographic("Calibri", "Light")
                .style("Regular", 300, false),
        )]);
        let resolution = book.resolve(&FontRequest::new("Carlito"));
        assert_ne!(resolution.kind(), ResolutionKind::MetricCompatible);
        assert_ne!(resolution.family(), Some("Calibri Light"));
        // Asked for by name, it is still found, and reported as such.
        let resolution = book.resolve(&FontRequest::new("Calibri"));
        assert_eq!(resolution.kind(), ResolutionKind::OtherName);
    }

    /// A book of Liberation Sans and Liberation Serif.
    fn book_with_serif_and_sans() -> FontBook {
        book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Liberation Serif")),
        ])
    }

    #[test]
    fn an_installed_family_comes_before_its_substitutes() {
        let book = book(&[
            system(TestFont::new("Caladea")),
            system(TestFont::new("Cambria")),
            system(TestFont::new("Carlito")),
            system(TestFont::new("Calibri")),
        ]);
        for family in ["Cambria", "Calibri"] {
            let resolution = book.resolve(&FontRequest::new(family));
            assert_eq!(resolution.kind(), ResolutionKind::Exact, "{family}");
            assert_eq!(resolution.family(), Some(family));
            assert!(!resolution.is_substitution(), "{family}");
        }
    }

    #[test]
    fn missing_when_nothing_fits() {
        let book = book(&[system(TestFont::new("Test Sans"))]);
        let resolution = book.resolve(&FontRequest::new("Garamond"));
        assert_eq!(resolution.kind(), ResolutionKind::Missing);
        assert_eq!(resolution.face(), None);
        assert_eq!(resolution.to_string(), "\"Garamond\" → no font available");
        assert_eq!(
            book.resolve(&FontRequest::new("")).kind(),
            ResolutionKind::Missing
        );
    }

    #[test]
    fn a_shared_resolver_answers_like_a_borrowing_one() {
        let book = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Test Sans")),
        ]);
        let requests = [
            FontRequest::new("Arial"),
            FontRequest::new("Test Sans").bold(true),
            FontRequest::new("Calibri"),
        ];
        let mut borrowing = FontResolver::new(&book);
        let mut shared = FontResolver::from_shared(Arc::new(book.clone()));
        for request in &requests {
            assert_eq!(borrowing.resolve(request), shared.resolve(request));
        }
        assert_eq!(borrowing.substitutions(), shared.substitutions());
        assert_eq!(shared.book().len(), 2);
    }

    #[test]
    fn the_report_lists_each_substitution_once() {
        let book = book(&[
            system(TestFont::new("Liberation Sans")),
            system(TestFont::new("Test Sans")),
        ]);
        let mut resolver = FontResolver::new(&book);
        for _ in 0..2 {
            resolver.resolve(&FontRequest::new("Arial"));
            resolver.resolve(&FontRequest::new("ARIAL"));
            // A generic family hint that changes nothing does not repeat the line.
            resolver.resolve(&FontRequest::new("Arial").generic(GenericFamily::SansSerif));
            resolver.resolve(&FontRequest::new("Test Sans"));
            resolver.resolve(&FontRequest::new("Test Sans").bold(true));
        }
        let report: Vec<String> = resolver
            .substitutions()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            report,
            [
                "\"Arial\" → \"Liberation Sans\" (metric-compatible substitute)",
                "\"Test Sans\" bold → \"Test Sans\" with synthetic bold",
            ]
        );
    }

    #[test]
    fn the_report_of_many_families_is_made_in_time() {
        let book = book(&[system(TestFont::new("Liberation Sans"))]);
        let mut resolver = FontResolver::new(&book);
        let start = std::time::Instant::now();
        for number in 0..40_000 {
            resolver.resolve(&FontRequest::new(format!("Family {number}")));
        }
        let taken = start.elapsed();
        assert_eq!(resolver.substitutions().len(), 40_000);
        // A tenth of what a file may take. Comparing each with all before it takes minutes.
        assert!(taken.as_secs() < 3, "{taken:?}");
    }
}
