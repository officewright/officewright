//! Entry points for the fuzz targets in `fuzz/`, the examples and the tests that use the
//! repository's test fonts: the layout's own code, reached without a whole document.
//! They are not part of the API and change with the code they reach.

use officewright_core::Pt;
use officewright_font::{FontBook, FontFace};

use crate::fonts::Fonts;
use crate::ir::{Document, Inline, Ligatures, LineDash, RunStyle};
use crate::itemize::{Item, TextRun, itemize, shape_runs};
use crate::metrics::{self, TypoRule};
use crate::report::{LayoutReport, Location};
use crate::shape::{Features, ShapeRequest, ShapedRun, Shaper, ShapingFace};
use crate::slot::{self, Slot};
use crate::symbol::SymbolFont;

/// A glyph as [`shape`] places it, in the face's design units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    id: u16,
    cluster: usize,
    x_advance: i32,
    x_offset: i32,
    y_offset: i32,
    unsafe_to_break: bool,
}

impl Glyph {
    /// The glyph's id in the face.
    pub fn id(self) -> u16 {
        self.id
    }

    /// The byte offset in the text of the first character the glyph stands for.
    pub fn cluster(self) -> usize {
        self.cluster
    }

    /// How far the glyph moves the pen.
    pub fn x_advance(self) -> i32 {
        self.x_advance
    }

    /// How far the glyph is drawn right of the pen.
    pub fn x_offset(self) -> i32 {
        self.x_offset
    }

    /// How far the glyph is drawn above the pen.
    pub fn y_offset(self) -> i32 {
        self.y_offset
    }

    /// Whether breaking the text at this glyph's cluster could change the shaping.
    pub fn unsafe_to_break(self) -> bool {
        self.unsafe_to_break
    }
}

/// The result of [`shape`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shaped {
    glyphs: Vec<Glyph>,
    nominal: bool,
    replaced: usize,
}

impl Shaped {
    /// The glyphs, left to right.
    pub fn glyphs(&self) -> &[Glyph] {
        &self.glyphs
    }

    /// Whether the text was shaped from the character map alone, because the face's
    /// layout tables could not be read.
    pub fn is_nominal(&self) -> bool {
        self.nominal
    }

    /// How many glyphs the face's layout tables named that the face does not have,
    /// replaced by the missing-glyph shape.
    pub fn replaced_glyphs(&self) -> usize {
        self.replaced
    }
}

/// How [`shape`] shapes a text: the features a run's formatting asks for, and the
/// script and language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    features: Features,
    script: Option<[u8; 4]>,
    language: Option<String>,
}

impl Settings {
    /// Kerning off, no ligatures or contextual alternates, the script taken from the
    /// text, no language.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets whether the text is kerned.
    pub fn with_kerning(mut self, kerning: bool) -> Self {
        self.features.kerning = kerning;
        self
    }

    /// Sets the ligatures.
    pub fn with_ligatures(mut self, ligatures: Ligatures) -> Self {
        self.features.ligatures = ligatures;
        self
    }

    /// Sets whether contextual alternates are used.
    pub fn with_contextual_alternates(mut self, on: bool) -> Self {
        self.features.contextual_alternates = on;
        self
    }

    /// Sets the script, as an ISO 15924 code such as `Latn`; a code that is not four
    /// letters leaves the script to be taken from the text.
    pub fn with_script(mut self, code: &str) -> Self {
        self.script = <[u8; 4]>::try_from(code.as_bytes()).ok();
        self
    }

    /// Sets the language, as a BCP 47 tag such as `ro`.
    pub fn with_language(mut self, tag: &str) -> Self {
        self.language = Some(tag.to_owned());
        self
    }

    fn request(&self) -> ShapeRequest {
        ShapeRequest {
            features: self.features,
            script: self.script,
            language: self.language.clone(),
        }
    }
}

/// Shapes `text` in `face`, left to right, as the layout shapes a run.
pub fn shape(face: &FontFace, text: &str, settings: &Settings) -> Shaped {
    shape_run(&ShapingFace::new(face.clone()), text, settings)
}

/// Shapes `text` as [`shape`] does, in pieces if it is long, as in a face of many lookups.
pub fn shape_in_pieces(face: &FontFace, text: &str, settings: &Settings) -> Shaped {
    shape_run(&ShapingFace::new(face.clone()).in_pieces(), text, settings)
}

fn shape_run(face: &ShapingFace, text: &str, settings: &Settings) -> Shaped {
    let run = Shaper::new().shape(face, text, &settings.request());
    Shaped {
        glyphs: run
            .glyphs()
            .iter()
            .map(|glyph| Glyph {
                id: glyph.glyph.to_u16(),
                cluster: glyph.cluster,
                x_advance: glyph.x_advance,
                x_offset: glyph.x_offset,
                y_offset: glyph.y_offset,
                unsafe_to_break: glyph.unsafe_to_break,
            })
            .collect(),
        nominal: run.is_nominal(),
        replaced: run.replaced_glyphs(),
    }
}

/// Shapes each request, a face of `faces` by its index, a text and settings, in turn with
/// one shaper, as the layout shapes the runs of a document: what one run leaves in the
/// shaper's caches must not change how another is shaped.
pub fn shape_in_turn(faces: &[FontFace], requests: &[(usize, &str, Settings)]) -> Vec<Shaped> {
    let faces: Vec<ShapingFace> = faces.iter().cloned().map(ShapingFace::new).collect();
    let mut shaper = Shaper::new();
    requests
        .iter()
        .filter_map(|(face, text, settings)| {
            let face = faces.get(*face)?;
            let run = shaper.shape(face, text, &settings.request());
            Some(Shaped {
                glyphs: glyphs(&run),
                nominal: run.is_nominal(),
                replaced: run.replaced_glyphs(),
            })
        })
        .collect()
}

/// Shapes each text in `face` with kerning, ligatures and contextual alternates off and
/// on, and once more with a script and a language given, and checks what the layout
/// relies on: every glyph is one the face has, and the clusters are character
/// boundaries of the text that never go backwards.
///
/// # Errors
///
/// What was wrong, naming the text, the settings and the glyph.
pub fn check_shaping(face: &FontFace, texts: &[&str]) -> Result<(), String> {
    let shaping_face = ShapingFace::new(face.clone());
    let mut shaper = Shaper::new();
    let every = Ligatures::default()
        .with_standard(true)
        .with_contextual(true)
        .with_historical(true)
        .with_discretional(true);
    let mut settings = Vec::new();
    for kerning in [false, true] {
        for (ligatures, alternates) in [(Ligatures::default(), false), (every, true)] {
            settings.push(
                Settings::new()
                    .with_kerning(kerning)
                    .with_ligatures(ligatures)
                    .with_contextual_alternates(alternates),
            );
        }
    }
    // An explicit script, right or wrong for the text, and a language with forms of its
    // own reach the script and language systems of the font's layout tables.
    settings.push(Settings::new().with_script("Latn").with_language("ro"));
    settings.push(Settings::new().with_script("Arab").with_language("ar"));
    for text in texts {
        for settings in &settings {
            let run = shaper.shape(&shaping_face, text, &settings.request());
            let mut previous = 0;
            for (index, glyph) in run.glyphs().iter().enumerate() {
                let at = || format!("{text:?} with {settings:?}, glyph {index}");
                if glyph.glyph.to_u16() >= face.glyph_count() {
                    return Err(format!(
                        "{}: glyph {} does not exist",
                        at(),
                        glyph.glyph.to_u16()
                    ));
                }
                if !text.is_char_boundary(glyph.cluster) {
                    return Err(format!(
                        "{}: cluster {} is not a character boundary",
                        at(),
                        glyph.cluster
                    ));
                }
                if glyph.cluster < previous {
                    return Err(format!(
                        "{}: cluster {} goes backwards",
                        at(),
                        glyph.cluster
                    ));
                }
                previous = glyph.cluster;
            }
        }
    }
    Ok(())
}

/// A run of a paragraph as [`paragraph`] itemizes and shapes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    text: String,
    source: String,
    face: Option<String>,
    size: f64,
    synthetic_bold: bool,
    synthetic_italic: bool,
    script: String,
    language: Option<String>,
    glyphs: Vec<Glyph>,
    glyph_count: u16,
    line: Option<LineHeight>,
}

impl Run {
    /// The line metrics of the face at the run's size; `None` without a face.
    pub fn line(&self) -> Option<LineHeight> {
        self.line
    }

    /// The text as drawn: capitals where the formatting asks, symbols as Unicode.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text the PDF gives for the run: the document's, but for the characters drawn as
    /// capitals, which stand for those capitals, and those of a symbol font, which stand for
    /// their codes.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The family name of the face, `None` without one.
    pub fn face(&self) -> Option<&str> {
        self.face.as_deref()
    }

    /// The size in points.
    pub fn size(&self) -> f64 {
        self.size
    }

    /// Whether bold is drawn by stroking the outlines.
    pub fn synthetic_bold(&self) -> bool {
        self.synthetic_bold
    }

    /// Whether italic is drawn by slanting the glyphs.
    pub fn synthetic_italic(&self) -> bool {
        self.synthetic_italic
    }

    /// The script, as an ISO 15924 code.
    pub fn script(&self) -> &str {
        &self.script
    }

    /// The language, as a BCP 47 tag.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// The glyphs, in the face's design units; clusters are byte offsets of
    /// [`text`](Self::text).
    pub fn glyphs(&self) -> &[Glyph] {
        &self.glyphs
    }
}

/// A paragraph as [`paragraph`] itemizes and shapes it.
#[derive(Clone, Debug)]
pub struct Paragraph {
    text: String,
    runs: Vec<Run>,
    others: usize,
    report: LayoutReport,
}

impl Paragraph {
    /// The paragraph's text as drawn.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The runs of text, in order.
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// How many pieces are not text: tabs, breaks, objects, note references.
    pub fn others(&self) -> usize {
        self.others
    }

    /// What the fonts did that differs from Word.
    pub fn report(&self) -> &LayoutReport {
        &self.report
    }
}

/// Itemizes and shapes the `inlines` of a paragraph of `document` with the fonts of
/// `book`, as the layout does.
pub fn paragraph(book: &FontBook, document: &Document, inlines: &[Inline]) -> Paragraph {
    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let location = Location::default();
    let itemized = itemize(document, inlines, &mut fonts, &location);
    let shaped = shape_runs(document, &itemized, &mut fonts, &mut shaper, &location);
    let text_runs = itemized.items.iter().filter_map(|item| match item {
        Item::Text(run) => Some(run),
        _ => None,
    });
    let runs = text_runs
        .zip(&shaped)
        .map(|(run, shaped)| {
            let face = run.face.and_then(|id| fonts.face(id));
            Run {
                text: itemized
                    .text
                    .get(run.range.clone())
                    .unwrap_or_default()
                    .to_owned(),
                source: itemized
                    .source
                    .get(run.source.clone())
                    .unwrap_or_default()
                    .to_owned(),
                face: face
                    .as_ref()
                    .and_then(|face| face.face().names().family())
                    .map(str::to_owned),
                size: run.size.0,
                synthetic_bold: run.synthetic_bold,
                synthetic_italic: run.synthetic_italic,
                script: String::from_utf8_lossy(&run.script).into_owned(),
                language: run.language.clone(),
                glyphs: shaped
                    .as_ref()
                    .map_or_else(Vec::new, |shaped| glyphs(shaped)),
                glyph_count: face.as_ref().map_or(0, |face| face.face().glyph_count()),
                line: face
                    .as_ref()
                    .map(|face| line_metrics(face.face(), run.size.0, TypoMetrics::default())),
            }
        })
        .collect();
    let others = itemized
        .items
        .iter()
        .filter(|item| !matches!(item, Item::Text(_)))
        .count();
    Paragraph {
        text: itemized.text,
        runs,
        others,
        report: fonts.into_report(),
    }
}

fn glyphs(run: &ShapedRun) -> Vec<Glyph> {
    run.glyphs()
        .iter()
        .map(|glyph| Glyph {
            id: glyph.glyph.to_u16(),
            cluster: glyph.cluster,
            x_advance: glyph.x_advance,
            x_offset: glyph.x_offset,
            y_offset: glyph.y_offset,
            unsafe_to_break: glyph.unsafe_to_break,
        })
        .collect()
}

/// Itemizes and shapes a paragraph as [`paragraph`] does and checks what the layout
/// relies on: the runs are the paragraph's text in order, each a whole number of
/// characters and at most 4096 bytes; a run that follows another of the same formatting,
/// face and script, cut for its length, starts where HarfRust starts a cluster (it draws
/// no dotted circle before it), and one that follows another run does not start with a
/// mark, a joiner or a soft hyphen of that run's run style (one of another run style
/// starts a run of its own); their source text follows in order and covers the
/// paragraph's; every glyph is one its face has; clusters are character boundaries of the
/// run's text that never go backwards.
///
/// # Errors
///
/// What was wrong, naming the run and the glyph.
pub fn check_paragraph(
    book: &FontBook,
    document: &Document,
    inlines: &[Inline],
) -> Result<(), String> {
    let mut fonts = Fonts::for_document(book, document);
    let location = Location::default();
    let itemized = itemize(document, inlines, &mut fonts, &location);
    let mut shaper = Shaper::new();
    let shaped = shape_runs(document, &itemized, &mut fonts, &mut shaper, &location);
    let mut shaped = shaped.iter().map(Option::as_deref);
    // The source text: each run's part follows the one before, and together they are
    // all of it.
    let mut source_end = 0;
    let mut previous: Option<(&TextRun, Option<&ShapedRun>)> = None;
    for (index, item) in itemized.items.iter().enumerate() {
        let Item::Text(run) = item else {
            previous = None;
            continue;
        };
        let this = shaped.next().flatten();
        let text = itemized.text.get(run.range.clone()).unwrap_or_default();
        if let Some((before, before_shaped)) = previous {
            let cut = before.face == run.face
                && before.style == run.style
                && before.size == run.size
                && before.formatted_size == run.formatted_size
                && before.synthetic_bold == run.synthetic_bold
                && before.synthetic_italic == run.synthetic_italic
                && before.typographic_ascent == run.typographic_ascent
                && before.line_height == run.line_height
                && before.cell == run.cell
                && before.script == run.script
                && before.language == run.language;
            if cut {
                // A run cut for its length starts where a cluster starts, so HarfRust
                // puts no dotted circle before it; unless the run before is one cluster,
                // with nowhere to be cut.
                let one_cluster = before_shaped
                    .is_none_or(|before| before.glyphs().iter().all(|glyph| glyph.cluster == 0));
                let dotted_circle = run
                    .face
                    .and_then(|id| fonts.face(id))
                    .and_then(|face| face.face().glyph_id('\u{25CC}'));
                let first = this.and_then(|shaped| shaped.glyphs().first());
                let starts_with_circle = first
                    .is_some_and(|glyph| glyph.cluster == 0 && Some(glyph.glyph) == dotted_circle);
                if starts_with_circle && !one_cluster && !text.starts_with('\u{25CC}') {
                    return Err(format!(
                        "item {index}, cut for its length, starts inside a cluster: {:?}",
                        text.chars().take(8).collect::<String>()
                    ));
                }
            } else if text.starts_with(crate::itemize::attaches)
                && !(text.starts_with('\u{00AD}') && before.style != run.style)
            {
                // A mark or joiner stays in the run of the character before it, and so does
                // a soft hyphen of its run style; one of another keeps its own font and
                // size, which the hyphen drawn at a break there takes.
                return Err(format!(
                    "item {index} starts with a mark or joiner: {text:?}"
                ));
            }
        }
        previous = Some((run, this));
        if run.source.start != source_end || itemized.source.get(run.source.clone()).is_none() {
            return Err(format!(
                "item {index}: source {:?} after {source_end} of {} bytes",
                run.source,
                itemized.source.len()
            ));
        }
        source_end = run.source.end;
    }
    if source_end != itemized.source.len() {
        return Err(format!(
            "the runs' source ends at {source_end} of {} bytes",
            itemized.source.len()
        ));
    }
    let paragraph = paragraph(book, document, inlines);
    let joined: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    if joined != paragraph.text {
        return Err(format!(
            "the runs {joined:?} are not the paragraph's text {:?}",
            paragraph.text
        ));
    }
    for (index, run) in paragraph.runs.iter().enumerate() {
        if run.text.is_empty() || run.text.len() > crate::itemize::MAX_RUN_BYTES {
            return Err(format!("run {index} has {} bytes", run.text.len()));
        }
        let mut previous = 0;
        for (number, glyph) in run.glyphs.iter().enumerate() {
            if glyph.id >= run.glyph_count {
                return Err(format!(
                    "run {index}, glyph {number}: glyph {} does not exist",
                    glyph.id
                ));
            }
            if !run.text.is_char_boundary(glyph.cluster) || glyph.cluster < previous {
                return Err(format!(
                    "run {index}, glyph {number}: cluster {} of {:?}",
                    glyph.cluster, run.text
                ));
            }
            previous = glyph.cluster;
        }
    }
    Ok(())
}

/// When the typographic metrics of a font replace its Windows ones, for
/// [`line_metrics`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypoMetrics {
    /// For TrueType fonts that set `USE_TYPO_METRICS`, as the layout does.
    #[default]
    TrueTypeOnly,
    /// For every font that sets the flag.
    Always,
    /// Never.
    Never,
}

/// A face's line metrics at a size, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineHeight {
    /// Above the baseline.
    pub ascent: f64,
    /// Below the baseline.
    pub descent: f64,
    /// The external leading.
    pub leading: f64,
    /// The height of a single-spaced line: the three together.
    pub height: f64,
}

/// The line metrics of `face` at `size` points, as the layout takes them: from the
/// Windows metrics, or the typographic ones where `typo` says so.
pub fn line_metrics(face: &FontFace, size: f64, typo: TypoMetrics) -> LineHeight {
    let rule = match typo {
        TypoMetrics::TrueTypeOnly => TypoRule::TrueTypeOnly,
        TypoMetrics::Always => TypoRule::Always,
        TypoMetrics::Never => TypoRule::Never,
    };
    let metrics = metrics::line_metrics(face, Pt(size), rule);
    LineHeight {
        ascent: metrics.ascent.0,
        descent: metrics.descent.0,
        leading: metrics.leading.0,
        height: metrics.height().0,
    }
}

/// Which of a run's fonts `ch` takes in `style`: `ascii`, `hAnsi`, `eastAsia` or `cs`.
pub fn font_slot(ch: char, style: &RunStyle) -> &'static str {
    match slot::slot(ch, style) {
        Slot::Ascii => "ascii",
        Slot::HighAnsi => "hAnsi",
        Slot::EastAsia => "eastAsia",
        Slot::ComplexScript => "cs",
    }
}

/// The Unicode character the layout draws for `code` of the symbol font `font` (Symbol
/// or Wingdings) when the font is not installed.
pub fn symbol_unicode(font: &str, code: u32) -> Option<char> {
    SymbolFont::of(font)?.unicode(code)
}

/// Whether face `index` of the font file `data` is given to HarfRust: its layout tables
/// are within what the layout lets HarfRust work on (issue #255).
pub fn layout_tables_within_budget(data: &[u8], index: u32) -> bool {
    crate::layout_tables::within_budget(data, index)
}

/// A word of a line as [`lay_out`] places it: what has no space in it, between spaces,
/// tabs and the pieces that are not text.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    text: String,
    start: f64,
    end: f64,
}

impl Word {
    /// The text as drawn.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where its first glyph starts, in points from the start edge of the column.
    pub fn start(&self) -> f64 {
        self.start
    }

    /// Where its last glyph ends.
    pub fn end(&self) -> f64 {
        self.end
    }
}

/// A line of a paragraph as [`lay_out`] breaks it.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    text: String,
    words: Vec<Word>,
    tabs: Vec<(f64, f64)>,
    width: f64,
    ascent: f64,
    descent: f64,
    height: f64,
    baseline: f64,
    end: &'static str,
}

impl Line {
    /// The text the line holds as drawn, a tab as `\t`.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The words, in order.
    pub fn words(&self) -> &[Word] {
        &self.words
    }

    /// Where each tab starts and ends, in points from the start edge of the column.
    pub fn tabs(&self) -> &[(f64, f64)] {
        &self.tabs
    }

    /// The width of what is on the line, without the spaces that hang at its end.
    pub fn width(&self) -> f64 {
        self.width
    }

    /// How far its text reaches above the baseline.
    pub fn ascent(&self) -> f64 {
        self.ascent
    }

    /// How far its text reaches below the baseline.
    pub fn descent(&self) -> f64 {
        self.descent
    }

    /// Its height, after the paragraph's line spacing.
    pub fn height(&self) -> f64 {
        self.height
    }

    /// Its baseline, from its top.
    pub fn baseline(&self) -> f64 {
        self.baseline
    }

    /// Why it ends: `wrap`, `break`, `page break`, `column break` or `paragraph`.
    pub fn end(&self) -> &'static str {
        self.end
    }
}

/// A paragraph as [`lay_out`] breaks it into lines.
#[derive(Clone, Debug)]
pub struct LaidOut {
    lines: Vec<Line>,
    height: f64,
    report: LayoutReport,
}

impl LaidOut {
    /// The height of all its lines.
    pub fn height(&self) -> f64 {
        self.height
    }

    /// The lines, in order.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// What the layout did that differs from Word.
    pub fn report(&self) -> &LayoutReport {
        &self.report
    }
}

/// Lays out `paragraph` of `document` in a column `width` points wide, with the fonts
/// of `book`, as the layout does.
pub fn lay_out(
    book: &FontBook,
    document: &Document,
    paragraph: &crate::ir::Paragraph,
    width: f64,
) -> LaidOut {
    use crate::lines::{LineEnd, PieceKind};

    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let location = Location::default();
    let layout = laid_out(
        document,
        paragraph,
        Pt(width),
        (&mut fonts, &mut shaper),
        &location,
    );
    let itemized = &layout.itemized;
    let lines = layout
        .lines
        .iter()
        .map(|line| {
            let mut words: Vec<Word> = Vec::new();
            let mut tabs = Vec::new();
            let mut text = String::new();
            // Whether the next glyph that is not a space starts a word.
            let mut new_word = true;
            for piece in &line.pieces {
                match &piece.kind {
                    PieceKind::Text { .. } | PieceKind::Hyphen { .. } => {
                        let hyphen = matches!(piece.kind, PieceKind::Hyphen { .. });
                        let glyphs = piece.glyphs(itemized);
                        for (index, glyph) in glyphs.iter().enumerate() {
                            // A cluster's text goes with its first glyph, whose search for
                            // the next cluster passes over its own glyphs once (#403).
                            let cluster = if hyphen {
                                "-".to_owned()
                            } else if glyphs
                                .get(index.wrapping_sub(1))
                                .is_some_and(|before| before.cluster == glyph.cluster)
                            {
                                String::new()
                            } else {
                                let end = glyphs
                                    .iter()
                                    .skip(index + 1)
                                    .find(|next| next.cluster != glyph.cluster)
                                    .map_or_else(
                                        || piece_text_end(&piece.kind),
                                        |next| next.cluster,
                                    );
                                itemized
                                    .text
                                    .get(glyph.cluster..end)
                                    .unwrap_or_default()
                                    .to_owned()
                            };
                            text.push_str(&cluster);
                            if cluster.chars().all(char::is_whitespace) && !cluster.is_empty() {
                                new_word = true;
                                continue;
                            }
                            let (start, end) = (glyph.x.0, glyph.x.0 + glyph.advance.0);
                            match words.last_mut() {
                                Some(word) if !new_word => {
                                    word.text.push_str(&cluster);
                                    word.end = word.end.max(end);
                                }
                                _ => words.push(Word {
                                    text: cluster,
                                    start,
                                    end,
                                }),
                            }
                            new_word = false;
                        }
                    }
                    PieceKind::Tab { .. } => {
                        text.push('\t');
                        tabs.push((piece.x.0, piece.x.0 + piece.width.0));
                        new_word = true;
                    }
                    PieceKind::Break { .. } | PieceKind::Object { .. } => new_word = true,
                }
            }
            Line {
                text,
                words,
                tabs,
                width: line.width.0,
                ascent: line.ascent.0,
                descent: line.descent.0,
                height: line.height.0,
                baseline: line.baseline.0,
                end: match line.end {
                    LineEnd::Wrap => "wrap",
                    LineEnd::Break => "break",
                    LineEnd::PageBreak => "page break",
                    LineEnd::ColumnBreak => "column break",
                    LineEnd::Paragraph => "paragraph",
                },
            }
        })
        .collect();
    LaidOut {
        lines,
        height: layout.height().0,
        report: fonts.into_report(),
    }
}

/// `paragraph` laid out as the layout does; a list item with its label as the first item
/// of its list.
fn laid_out(
    document: &Document,
    paragraph: &crate::ir::Paragraph,
    width: Pt,
    (fonts, shaper): (&mut Fonts<'_>, &mut Shaper),
    location: &Location,
) -> crate::paragraph::ParagraphLayout {
    let label = paragraph
        .list()
        .and_then(|item| crate::lists::Counters::default().label(document, &item, location));
    crate::paragraph::lay_out_with(
        document,
        (paragraph, label.as_ref()),
        width,
        (fonts, shaper),
        location,
        None,
    )
}

/// The space between a paragraph with `above` of `document` and the one with `below`
/// that follows it.
pub fn space_between(
    document: &Document,
    above: &crate::ir::ParagraphProps,
    below: &crate::ir::ParagraphProps,
) -> f64 {
    crate::paragraph::space_between(document, above, below).0
}

/// Where the drawn text of a text piece ends.
fn piece_text_end(kind: &crate::lines::PieceKind) -> usize {
    match kind {
        crate::lines::PieceKind::Text { text, .. } => text.end,
        _ => 0,
    }
}

/// The item of the paragraph `piece` draws.
fn piece_item(piece: &crate::lines::Piece) -> usize {
    use crate::lines::PieceKind;
    match &piece.kind {
        PieceKind::Text { item, .. }
        | PieceKind::Hyphen { item, .. }
        | PieceKind::Tab { item, .. }
        | PieceKind::Break { item }
        | PieceKind::Object { item, .. } => *item,
    }
}

/// Lays out `paragraph` of `document` in a column `width` points wide with the fonts of
/// `book`, and checks what pagination relies on: the lines hold the paragraph's text in
/// order, all of it, each byte once; a line wider than its room is one the breaker
/// marks as holding a piece too wide for any line, and the report says so, or, before
/// Word 2013's mode, one with a tab from within its room to a stop past it; a line
/// starts with a soft hyphen only where a line may end before it; heights and baselines
/// are numbers, heights and widths not negative, and the room below a line's text that
/// may reach past the bottom of the body is a part of its height.
pub fn check_lines(
    book: &FontBook,
    document: &Document,
    paragraph: &crate::ir::Paragraph,
    width: f64,
) -> Result<(), String> {
    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let location = Location::default();
    let layout = laid_out(
        document,
        paragraph,
        Pt(width),
        (&mut fonts, &mut shaper),
        &location,
    );
    let report = fonts.into_report();
    let reported = report
        .iter()
        .any(|entry| entry.kind() == crate::ReportKind::Overflow);
    let indent = paragraph.props().indent();
    let (text, _) = crate::lines::break_text(&layout.itemized);
    let breaks = crate::breaks::BreakMap::new(&text, paragraph.props().word_wrap());
    // A list label aligned at the centre or the end gives the first line the room it
    // moves back by: half its width, or all of it, measured on the pieces of every line,
    // since a label wider than the line wraps and the first line moves back by all of it.
    let label_room = match layout.itemized.label {
        Some(label) => {
            let width: f64 = layout
                .lines
                .iter()
                .flat_map(|line| &line.pieces)
                .filter(|piece| piece_item(piece) < label.text)
                .map(|piece| piece.width.0)
                .sum();
            match label.alignment {
                crate::ir::LevelAlignment::Center => width / 2.0,
                crate::ir::LevelAlignment::End => width,
                _ => 0.0,
            }
        }
        None => 0.0,
    };
    // The first-line indent and the label are on the first line of the text, after the page
    // and column breaks the paragraph begins with.
    let mut end = 0;
    for (index, line) in layout.lines.iter().enumerate() {
        if line.range.start != end {
            return Err(format!(
                "line {index} starts at {} after {end}",
                line.range.start
            ));
        }
        end = line.range.end;
        let first =
            crate::pages::beside_text(&layout, index).map_or(index == 0, std::cmp::Ordering::is_eq);
        let label_room = if first { label_room } else { 0.0 };
        let room = width
            - indent.start().0
            - indent.end().0
            - if first { indent.first_line().0 } else { 0.0 }
            + label_room;
        let wide = line.width.0 > room.max(0.0) + 1e-6 && line.width.0 > 0.0;
        let beyond = document.settings().compat_mode() < crate::ir::CompatMode::Word2013
            && line.pieces.iter().any(|piece| {
                matches!(piece.kind, crate::lines::PieceKind::Tab { .. })
                    && piece.x.0 <= line.end_edge.0 + 1e-6
                    && piece.x.0 + piece.width.0 > line.end_edge.0 + 1e-6
            });
        if wide && !(line.overflow && reported) && !beyond {
            return Err(format!(
                "line {index} is {} wide in {room}: {:?}",
                line.width.0,
                text.get(line.range.clone())
            ));
        }
        // A soft hyphen starts a line only where a line may end before it, never where
        // a cut moved back before it.
        let starts_with_soft_hyphen = text
            .get(line.range.clone())
            .is_some_and(|line| line.starts_with('\u{00AD}'));
        if index > 0 && starts_with_soft_hyphen && breaks.at(line.range.start).is_none() {
            return Err(format!(
                "line {index} starts with a soft hyphen it may not start with"
            ));
        }
        let numbers = [
            line.height.0,
            line.baseline.0,
            line.ascent.0,
            line.descent.0,
            line.width.0,
            line.below_text.0,
        ];
        if numbers.iter().any(|number| !number.is_finite())
            || line.height.0 < 0.0
            || line.width.0 < -1e-9
            || !(0.0..=line.height.0).contains(&line.below_text.0)
        {
            return Err(format!("line {index}: {numbers:?}"));
        }
    }
    if layout.lines.is_empty() {
        return Err("no line".to_owned());
    }
    if end != text.len() {
        return Err(format!("the lines end at {end} of {} bytes", text.len()));
    }
    Ok(())
}

/// Paragraphs laid out and drawn by [`paint`]: what the display list holds, one line
/// per item, and what the layout reported.
#[derive(Clone, Debug)]
pub struct Painted {
    text: String,
    report: LayoutReport,
}

impl Painted {
    /// The display list as text, positions and sizes in twips from the column's top
    /// left corner:
    ///
    /// - `glyphs FACE SIZE #RRGGBB @X,Y [bold] [italic] [scale S] "TEXT" ID@X[,Y] ...`
    ///   where `FACE` is the family, then the face's style unless it is Regular
    ///   (`Carlito Bold`), `bold` and `italic` are synthetic, and glyph places are from
    ///   the run's origin on its baseline;
    /// - `rect @X,Y WxH #RRGGBB`;
    /// - `line X,Y X,Y WIDTH STYLE #RRGGBB`;
    /// - `image N @X,Y WxH [rotated DEGREES] [flipped-horizontally] [flipped-vertically]`;
    /// - `clip @X,Y WxH` and `end clip`, around what the clip keeps to its rectangle.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What the layout did that differs from Word.
    pub fn report(&self) -> &LayoutReport {
        &self.report
    }
}

/// The display list `items` as text, as [`Painted::text`] describes it, with the face
/// names of `fonts`.
fn display_text(items: &[crate::display::DisplayItem], fonts: &mut Fonts<'_>) -> String {
    use std::fmt::Write as _;

    use crate::display::{DisplayItem, LineStyle, UnderlineDashes};

    let twips = |pt: Pt| (pt.0 * 20.0).round() as i64;
    let hex = |color: officewright_core::Color| {
        format!(
            "#{:02X}{:02X}{:02X}",
            color.red(),
            color.green(),
            color.blue()
        )
    };
    let mut text = String::new();
    for item in items {
        let _ = match item {
            DisplayItem::Glyphs(run) => {
                let family = fonts
                    .face(run.face)
                    .map(|face| {
                        let names = face.face().names();
                        let family = names.family().unwrap_or_default();
                        match names.subfamily() {
                            Some(style) if style != "Regular" => format!("{family} {style}"),
                            _ => family.to_owned(),
                        }
                    })
                    .unwrap_or_default();
                let mut flags = String::new();
                if run.synthetic_bold {
                    flags.push_str(" bold");
                }
                if run.synthetic_italic {
                    flags.push_str(" italic");
                }
                if (run.h_scale - 1.0).abs() > 1e-9 {
                    let _ = write!(flags, " scale {}", run.h_scale);
                }
                let words: String = run
                    .clusters
                    .iter()
                    .map(|cluster| cluster.text.as_str())
                    .collect();
                let glyphs: Vec<String> = run
                    .clusters
                    .iter()
                    .flat_map(|cluster| &cluster.glyphs)
                    .map(|glyph| {
                        if twips(glyph.y) == 0 {
                            format!("{}@{}", glyph.glyph.to_u16(), twips(glyph.x))
                        } else {
                            format!(
                                "{}@{},{}",
                                glyph.glyph.to_u16(),
                                twips(glyph.x),
                                twips(glyph.y)
                            )
                        }
                    })
                    .collect();
                writeln!(
                    text,
                    "glyphs {family} {} {} @{},{}{flags} {words:?} {}",
                    twips(run.size),
                    hex(run.color),
                    twips(run.origin.x),
                    twips(run.origin.y),
                    glyphs.join(" ")
                )
            }
            DisplayItem::Leader(leader) => {
                let runs: Vec<DisplayItem> =
                    leader.runs().into_iter().map(DisplayItem::Glyphs).collect();
                text.push_str(&display_text(&runs, fonts));
                Ok(())
            }
            DisplayItem::Rect {
                at,
                width,
                height,
                color,
            } => writeln!(
                text,
                "rect @{},{} {}x{} {}",
                twips(at.x),
                twips(at.y),
                twips(*width),
                twips(*height),
                hex(*color)
            ),
            DisplayItem::Line(line) => {
                let style = match line.style {
                    LineStyle::Solid => "solid",
                    LineStyle::Dotted => "dotted",
                    LineStyle::Dashed => "dashed",
                    LineStyle::DotDash => "dot-dash",
                    LineStyle::DotDotDash => "dot-dot-dash",
                    LineStyle::Wave => "wave",
                    LineStyle::Shape(dash) => match dash {
                        LineDash::Dot => "shape-dot",
                        LineDash::Dash => "shape-dash",
                        LineDash::LongDash => "shape-long-dash",
                        LineDash::DashDot => "shape-dash-dot",
                        LineDash::LongDashDot => "shape-long-dash-dot",
                        LineDash::LongDashDotDot => "shape-long-dash-dot-dot",
                        LineDash::SystemDash => "shape-system-dash",
                        LineDash::SystemDot => "shape-system-dot",
                        LineDash::SystemDashDot => "shape-system-dash-dot",
                        LineDash::SystemDashDotDot => "shape-system-dash-dot-dot",
                        _ => "shape-solid",
                    },
                    LineStyle::Dashes(pattern) => match pattern {
                        UnderlineDashes::Dotted => "underline-dotted",
                        UnderlineDashes::Dash => "underline-dash",
                        UnderlineDashes::DashLong => "underline-dash-long",
                        UnderlineDashes::DotDash => "underline-dot-dash",
                        UnderlineDashes::DotDotDash => "underline-dot-dot-dash",
                    },
                    LineStyle::Wavy(_) => "underline-wave",
                };
                writeln!(
                    text,
                    "line {},{} {},{} {} {style} {}",
                    twips(line.from.x),
                    twips(line.from.y),
                    twips(line.to.x),
                    twips(line.to.y),
                    twips(line.width),
                    hex(line.color)
                )
            }
            DisplayItem::Image(image) => {
                let mut flags = String::new();
                if image.rotation != 0.0 {
                    let _ = write!(flags, " rotated {}", image.rotation);
                }
                if image.flip_horizontal {
                    flags.push_str(" flipped-horizontally");
                }
                if image.flip_vertical {
                    flags.push_str(" flipped-vertically");
                }
                writeln!(
                    text,
                    "image {} @{},{} {}x{}{flags}",
                    image.image.index(),
                    twips(image.at.x),
                    twips(image.at.y),
                    twips(image.width),
                    twips(image.height)
                )
            }
            DisplayItem::PushClip { at, width, height } => writeln!(
                text,
                "clip @{},{} {}x{}",
                twips(at.x),
                twips(at.y),
                twips(*width),
                twips(*height)
            ),
            DisplayItem::PopClip => writeln!(text, "end clip"),
            DisplayItem::Link {
                at,
                width,
                height,
                target,
            } => {
                let target = match &**target {
                    crate::ir::LinkTarget::Uri(uri) => format!("uri {uri}"),
                    crate::ir::LinkTarget::Bookmark(name) => format!("bookmark {name}"),
                };
                writeln!(
                    text,
                    "link @{},{} {}x{} to {target}",
                    twips(at.x),
                    twips(at.y),
                    twips(*width),
                    twips(*height)
                )
            }
            DisplayItem::Destination { at, name } => {
                writeln!(text, "destination {name} @{},{}", twips(at.x), twips(at.y))
            }
        };
    }
    text
}

/// Lays out `paragraphs` of `document` one under the other, with the space between
/// them, in a column `width` points wide with the fonts of `book`, and draws them.
pub fn paint(
    book: &FontBook,
    document: &Document,
    paragraphs: &[crate::ir::Paragraph],
    width: f64,
) -> Painted {
    use crate::display::{Painting, Point};

    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let location = Location::default();
    let mut items = Vec::new();
    let mut top = 0.0;
    let mut leaders = crate::display::LeaderBudget::default();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        // The space above the first paragraph is its own; between two, the larger.
        let previous = index.checked_sub(1).and_then(|i| paragraphs.get(i));
        top += match previous {
            Some(previous) => {
                crate::paragraph::space_between(document, previous.props(), paragraph.props())
            }
            None => crate::paragraph::space_before(document, paragraph.props()),
        }
        .0;
        let layout = laid_out(
            document,
            paragraph,
            Pt(width),
            (&mut fonts, &mut shaper),
            &location,
        );
        let mut painting = Painting {
            document,
            paragraph,
            layout: &layout,
            fonts: &mut fonts,
            location: &location,
            background: None,
            leaders: &mut leaders,
            page: None,
            floats: Vec::new(),
            exclusions: None,
            bar_reach: (0.0, 0.0),
        };
        let origin = Point {
            x: Pt(0.0),
            y: Pt(top),
        };
        painting.paint(0..layout.lines.len(), origin, &mut items);
        top += layout.height().0;
    }
    let text = display_text(&items, &mut fonts);
    Painted {
        text,
        report: fonts.into_report(),
    }
}

/// A document laid out on pages by [`paginate`].
#[derive(Clone, Debug)]
pub struct Paginated {
    pages: Vec<PageDump>,
    report: LayoutReport,
}

/// A page of a [`Paginated`] document.
#[derive(Clone, Debug)]
pub struct PageDump {
    number: u32,
    section: usize,
    size: (f64, f64),
    body: (f64, f64, f64, f64),
    fragments: Vec<FragmentDump>,
    text: String,
}

/// Lines of a paragraph, or bands of a table, on a [`PageDump`].
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentDump {
    paragraph: usize,
    lines: std::ops::Range<usize>,
    top: f64,
    height: f64,
}

impl Paginated {
    /// The pages.
    pub fn pages(&self) -> &[PageDump] {
        &self.pages
    }

    /// What the layout did that differs from Word.
    pub fn report(&self) -> &LayoutReport {
        &self.report
    }
}

impl PageDump {
    /// Its number as page numbers show it.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// Its section, by its place in the document.
    pub fn section(&self) -> usize {
        self.section
    }

    /// Its width and height, in points.
    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    /// The area the body text flows in: left, top, width and bottom, in points from the
    /// page's top left corner.
    pub fn body(&self) -> (f64, f64, f64, f64) {
        self.body
    }

    /// The parts of paragraphs on it, top to bottom.
    pub fn fragments(&self) -> &[FragmentDump] {
        &self.fragments
    }

    /// What it draws, as [`Painted::text`] describes it, positions from the page's top
    /// left corner.
    pub fn text(&self) -> &str {
        &self.text
    }
}

impl FragmentDump {
    /// The paragraph or table, by its place among the paragraphs and tables of the body
    /// in reading order, a table counting as one, whatever its cells hold.
    pub fn paragraph(&self) -> usize {
        self.paragraph
    }

    /// Its lines of the paragraph, or bands of the table.
    pub fn lines(&self) -> std::ops::Range<usize> {
        self.lines.clone()
    }

    /// The top of its first line, in points from the top of the page.
    pub fn top(&self) -> f64 {
        self.top
    }

    /// The height of its lines.
    pub fn height(&self) -> f64 {
        self.height
    }
}

/// Lays out the body of `document` on pages with the fonts of `book`, at most
/// `max_pages` of them.
pub fn paginate(
    book: &FontBook,
    document: &Document,
    max_pages: usize,
) -> Result<Paginated, String> {
    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let laid = crate::pages::paginate(document, &mut fonts, &mut shaper, max_pages)
        .map_err(|err| err.to_string())?;
    let pages = laid
        .pages
        .iter()
        .map(|page| PageDump {
            number: page.number,
            section: page.section,
            size: (page.width.0, page.height.0),
            body: (
                page.body.left.0,
                page.body.top.0,
                page.body.width.0,
                page.body.bottom.0,
            ),
            fragments: page
                .fragments
                .iter()
                .map(|fragment| FragmentDump {
                    paragraph: fragment.paragraph,
                    lines: fragment.lines.clone(),
                    top: fragment.top.0,
                    height: fragment.height.0,
                })
                .collect(),
            text: display_text(&page.items, &mut fonts),
        })
        .collect();
    Ok(Paginated {
        pages,
        report: fonts.into_report(),
    })
}

/// Whether `flowed` is a table whose position is measured down from its paragraph.
fn down_from_text(flowed: &crate::pages::Flowed<'_>) -> bool {
    use crate::ir::{VerticalPlacement, VerticalReference};
    let position = flowed
        .table()
        .and_then(|(table, _)| table.props().position());
    position.is_some_and(|position| {
        let down = position.vertical();
        down.relative_to() == VerticalReference::Paragraph
            && matches!(down.placement(), VerticalPlacement::Offset(y) if y.0 >= 0.0)
    })
}

/// Lays out `document` on pages, at most `max_pages`, and checks what the rest of the
/// layout relies on:
/// - there is a page, and no more than one a line, besides a blank page and a page
///   without lines for each section and the page of an empty document; a document past
///   `max_pages` is an error only when its lines, counted paragraph by paragraph and for a
///   table as the most pieces it may be cut into, could not take that many;
/// - every paragraph has a line, and every line is on exactly one page, in reading order,
///   a table's lines being the pieces it is put on pages in, none for one that floats;
/// - the areas of a page are columns of its sections, inside the page's body down the page,
///   those of a section below the text of the one above it, and are filled in order;
/// - lines are inside their area down the page, but for a single line that nothing could
///   move further, at the top of its area or below its table's header rows repeated
///   there, for the room multiple line spacing adds below the text of the last line of a
///   paragraph's lines in the area, and for endnotes under their continuation separator,
///   which may go lower by its room as far as the footer, and lines in an area do not
///   overlap;
/// - a table's header rows are repeated only at the top of an area, and only above more of
///   that table;
/// - each paragraph is on a page of its section's size, in the column of its section that
///   its area is, and the first paragraph of a section that starts on a new page or in a
///   new column starts its page, a page of that section, or its area;
/// - the lines of a paragraph are laid out for the width of the area they are in, which
///   [`check_lines`] holds lines to, and a table is fitted to that of the area it starts in,
///   but where the report says that a paragraph keeps its lines;
/// - page numbers grow by one within a section, and what pages draw is at finite places;
/// - each clip a page starts ends on that page, and nothing ends a clip it did not start.
pub fn check_pages(book: &FontBook, document: &Document, max_pages: usize) -> Result<(), String> {
    use crate::display::DisplayItem;
    use crate::ir::SectionStart;

    let mut fonts = Fonts::for_document(book, document);
    let mut shaper = Shaper::new();
    let sections = document.sections();
    let (flow, _) = crate::pages::flow(document, &mut fonts).map_err(|err| err.to_string())?;
    let counts = crate::pages::laid_columns(document, &flow);
    let columned = |index: usize| Some((sections.get(index)?, counts.get(index)?.count));
    let size_of = |section: usize| sections.get(section).map(|section| section.page().size());
    let bound = |lines: usize| lines + 2 * sections.len() + 1;
    let laid = match crate::pages::paginate(document, &mut fonts, &mut shaper, max_pages) {
        Ok(laid) => laid,
        Err(crate::Error::TooManyPages { .. }) => {
            // Counted on its own, each paragraph's lines; twice that leaves room for the
            // values fields show on pages.
            let mut lines = 0;
            for flowed in &flow {
                let width = columned(flowed.section)
                    .map_or(officewright_core::Pt(0.0), |(section, count)| {
                        crate::pages::narrowest_column(section, count)
                    });
                lines += match &flowed.content {
                    crate::pages::Content::Paragraph(paragraph, label) => {
                        crate::paragraph::lay_out_with(
                            document,
                            (paragraph, label.as_ref()),
                            width,
                            (&mut fonts, &mut shaper),
                            &flowed.location,
                            None,
                        )
                        .lines
                        .len()
                    }
                    crate::pages::Content::Table(table, labels) => {
                        let mut leaders = crate::display::LeaderBudget::default();
                        let mut measured = crate::tables::Measured::new();
                        let mut context = crate::tables::Context {
                            document,
                            fonts: &mut fonts,
                            shaper: &mut shaper,
                            leaders: &mut leaders,
                            values: None,
                            measured: &mut measured,
                        };
                        crate::tables::Prepared::new(
                            table,
                            labels,
                            width,
                            &flowed.location,
                            &mut context,
                        )
                        .pieces_bound(&mut context)
                    }
                };
            }
            if bound(2 * lines) > max_pages {
                return Ok(());
            }
            return Err(format!(
                "more than {max_pages} pages for {lines} lines in {} sections",
                sections.len()
            ));
        }
        Err(err) => return Err(err.to_string()),
    };
    if laid.pages.is_empty() {
        return Err("no page".to_owned());
    }
    let keeps_lines = fonts.into_report().iter().any(|entry| {
        let message = entry.message();
        message.starts_with("paragraphs that go on to columns of another width")
    });
    if laid.lines.len() != flow.len() {
        return Err(format!(
            "{} paragraphs laid out of {}",
            laid.lines.len(),
            flow.len()
        ));
    }
    let without = laid.lines.iter().zip(&flow);
    if let Some(index) = without
        .map(|(&count, flowed)| count == 0 && !flowed.floats)
        .position(|empty| empty)
    {
        return Err(format!("paragraph {index} has no line"));
    }
    let total: usize = laid.lines.iter().sum();
    if laid.pages.len() > bound(total) {
        return Err(format!(
            "{} pages for {total} lines in {} sections",
            laid.pages.len(),
            sections.len()
        ));
    }
    // Every line once, in order.
    let mut next = (0usize, 0usize);
    let skip_empty = |next: &mut (usize, usize)| {
        while laid.lines.get(next.0).is_some_and(|&count| next.1 >= count) {
            *next = (next.0 + 1, 0);
        }
    };
    for (number, page) in laid.pages.iter().enumerate() {
        if let Some(problem) = areas_problem(page, &columned) {
            return Err(format!("page {number}: {problem}"));
        }
        let mut bottom = f64::NEG_INFINITY;
        let mut above = None;
        for (position, fragment) in page.fragments.iter().enumerate() {
            // Lines in another area than those above are at its top.
            let starts_area = above.replace(fragment.area) != Some(fragment.area);
            if starts_area {
                bottom = f64::NEG_INFINITY;
            }
            let area = page
                .areas
                .get(fragment.area)
                .ok_or_else(|| format!("page {number}: no area {}", fragment.area))?;
            skip_empty(&mut next);
            if (fragment.paragraph, fragment.lines.start) != next {
                return Err(format!(
                    "page {number}: lines {:?} of paragraph {} where line {} of paragraph {} \
                     comes next",
                    fragment.lines, fragment.paragraph, next.1, next.0
                ));
            }
            if fragment.lines.is_empty() {
                return Err(format!("page {number}: an empty fragment"));
            }
            next = (fragment.paragraph, fragment.lines.end);
            let (top, end) = (fragment.top.0, fragment.top.0 + fragment.height.0);
            if !top.is_finite() || !end.is_finite() {
                return Err(format!("page {number}: a fragment at {top}"));
            }
            // A cut floating table starts at its position, which may be over the text above
            // unless it is measured down from its paragraph, and the paragraph after it goes
            // beside its last piece.
            let below_text = fragment.lines.start == 0
                && flow.get(fragment.paragraph).is_some_and(down_from_text);
            if top < bottom - 1e-6 && (!fragment.beside || below_text) {
                return Err(format!(
                    "page {number}: a fragment at {top} overlaps the one above"
                ));
            }
            if !fragment.beside {
                bottom = end;
            }
            let flowed = flow
                .get(fragment.paragraph)
                .ok_or_else(|| format!("page {number}: no paragraph {}", fragment.paragraph))?;
            if size_of(flowed.section) != size_of(page.section) {
                return Err(format!(
                    "page {number} of section {} holds paragraph {} of section {}, of another \
                     size",
                    page.section, fragment.paragraph, flowed.section
                ));
            }
            let column = columned(flowed.section).and_then(|columns| {
                crate::pages::column_body(columns, area.column, (area.body.top, area.body.bottom))
            });
            if column != Some(area.body) {
                return Err(format!(
                    "page {number}: paragraph {} of section {} is in {:?}, which is not \
                     column {} of its section",
                    fragment.paragraph, flowed.section, area.body, area.column
                ));
            }
            if let Some(fitted) = fragment.fitted.filter(|_| !keeps_lines) {
                if fitted != area.body.width {
                    return Err(format!(
                        "page {number}: lines {:?} of paragraph {} are laid out for a width of \
                         {}, in a column {} wide",
                        fragment.lines, fragment.paragraph, fitted.0, area.body.width.0
                    ));
                }
            }
            let starts_section = fragment.lines.start == 0
                && flowed.section > 0
                && (0..fragment.paragraph)
                    .rev()
                    .find(|&before| laid.lines.get(before).is_none_or(|&count| count > 0))
                    .and_then(|before| flow.get(before))
                    .is_none_or(|before| before.section != flowed.section);
            let start = sections
                .get(flowed.section)
                .map(crate::ir::Section::start)
                .unwrap_or_default();
            let at_top = match start {
                SectionStart::Continuous => true,
                // The columns before may hold the rest of a footnote alone.
                _ => position == 0 && (fragment.area == 0 || document.has_notes()),
            };
            if starts_section && !at_top {
                return Err(format!(
                    "page {number}: section {} starts below paragraph {} of its page",
                    flowed.section,
                    fragment.paragraph - 1
                ));
            }
            let next_page = start != SectionStart::Continuous;
            if starts_section && next_page && page.section != flowed.section {
                return Err(format!(
                    "page {number} of section {} holds the start of section {}",
                    page.section, flowed.section
                ));
            }
            // At the top of the area, or below the header rows its table repeats there.
            let forced = fragment.lines.len() == 1
                && page.fragments.get(..position).is_some_and(|above| {
                    above
                        .iter()
                        .rev()
                        .take_while(|f| f.area == fragment.area)
                        .all(|f| f.repeated && f.paragraph == fragment.paragraph)
                });
            let text_end = end - fragment.below_text.0;
            // Endnotes go lower by the room of their continuation separator, as far as the
            // footer, in Word 2013 and later.
            let mut bottom = area.body.bottom.0;
            if let (Some(room), Some(crate::pages::Endnote::Note { .. })) =
                (page.under_separator, flowed.endnote)
            {
                if document.settings().compat_mode() >= crate::ir::CompatMode::Word2013 {
                    bottom = (bottom + room.0).min(page.footer_top.0).max(bottom);
                }
            }
            if (top < area.body.top.0 - 1e-6 && !fragment.beside)
                || (text_end > bottom + 1e-6 && !forced)
            {
                return Err(format!(
                    "page {number}: lines from {top} to {end} outside their area from {} to \
                     {bottom}",
                    area.body.top.0
                ));
            }
        }
        if number > 0 {
            let previous = laid.pages.get(number - 1);
            if previous.is_some_and(|previous| {
                previous.section == page.section && previous.number.saturating_add(1) != page.number
            }) {
                return Err(format!(
                    "page {number}: numbered {} after {:?}",
                    page.number,
                    previous.map(|p| p.number)
                ));
            }
        }
        if !clips_balanced(&page.items) {
            return Err(format!(
                "page {number}: a clip it starts does not end on it, or one ends that it \
                 did not start"
            ));
        }
        for item in &page.items {
            let finite = match item {
                DisplayItem::Glyphs(run) => {
                    run.origin.x.0.is_finite() && run.origin.y.0.is_finite()
                }
                DisplayItem::Leader(leader) => {
                    let at = leader.run.origin;
                    at.x.0.is_finite() && at.y.0.is_finite() && leader.width.0.is_finite()
                }
                DisplayItem::Rect {
                    at, width, height, ..
                } => {
                    at.x.0.is_finite()
                        && at.y.0.is_finite()
                        && width.0.is_finite()
                        && height.0.is_finite()
                }
                DisplayItem::Line(line) => {
                    line.from.x.0.is_finite()
                        && line.from.y.0.is_finite()
                        && line.to.x.0.is_finite()
                        && line.to.y.0.is_finite()
                }
                DisplayItem::Image(image) => image.at.x.0.is_finite() && image.at.y.0.is_finite(),
                DisplayItem::PushClip { at, width, height }
                | DisplayItem::Link {
                    at, width, height, ..
                } => {
                    at.x.0.is_finite()
                        && at.y.0.is_finite()
                        && width.0.is_finite()
                        && height.0.is_finite()
                }
                DisplayItem::Destination { at, .. } => at.x.0.is_finite() && at.y.0.is_finite(),
                DisplayItem::PopClip => true,
            };
            if !finite {
                return Err(format!("page {number}: {item:?} is not at a finite place"));
            }
        }
    }
    skip_empty(&mut next);
    if next.0 < laid.lines.len() {
        return Err(format!(
            "line {} of paragraph {} is on no page",
            next.1, next.0
        ));
    }
    Ok(())
}

/// What is wrong with the areas of `page` as columns of the sections `columned` gives with
/// how many they are laid out in, and with where the header
/// rows repeated on it are, if anything is: see [`check_pages`].
fn areas_problem<'d>(
    page: &crate::pages::Page,
    columned: &impl Fn(usize) -> Option<(&'d crate::ir::Section, usize)>,
) -> Option<String> {
    if page.areas.is_empty() {
        return Some("no area".to_owned());
    }
    let mut before: Option<crate::pages::Area> = None;
    for (index, area) in page.areas.iter().enumerate() {
        let column = columned(area.section).and_then(|columns| {
            crate::pages::column_body(columns, area.column, (area.body.top, area.body.bottom))
        });
        if column != Some(area.body) {
            return Some(format!(
                "area {index} is no column of its section: {area:?}"
            ));
        }
        // A page whose margins and frames leave no room has a body that ends above its top.
        if area.body.top.0 < page.body.top.0 - 1e-6
            || area.body.bottom.0 > page.body.bottom.0 + 1e-6
        {
            return Some(format!("area {index} is outside the body: {area:?}"));
        }
        // The first column of a section, below the text of the one above it on the page, or
        // the one after the area before.
        let follows = match before {
            Some(before) if area.column > 0 => {
                area.section == before.section
                    && area.column == before.column + 1
                    && (area.body.top, area.body.bottom) == (before.body.top, before.body.bottom)
            }
            Some(before) => {
                let above = page.fragments.iter().take_while(|above| above.area < index);
                let ends = above.map(|above| above.top.0 + above.height.0);
                area.section > before.section
                    && area.body.top.0 >= ends.fold(before.body.top.0, f64::max) - 1e-6
                    && area.body.bottom.0 <= before.body.bottom.0
            }
            None => area.column == 0,
        };
        if !follows {
            return Some(format!(
                "area {index} does not follow the one before: {area:?}"
            ));
        }
        before = Some(*area);
        // Repeated header rows start the area, and more of their table follows them.
        let fragments = page.area_fragments(index);
        let repeated = fragments.iter().take_while(|f| f.repeated).count();
        let misplaced = fragments.iter().skip(repeated).any(|f| f.repeated);
        let alone = repeated > 0
            && fragments.get(repeated).is_none_or(|after| {
                fragments
                    .first()
                    .is_some_and(|first| first.paragraph != after.paragraph)
            });
        if misplaced || alone {
            return Some(format!(
                "header rows repeated other than at the top of area {index} above more of \
                 their table"
            ));
        }
    }
    // The areas are filled in order, so that `area_fragments` finds them.
    let mut filled = page.fragments.iter().map(|fragment| fragment.area);
    let mut last = 0;
    filled
        .any(|area| std::mem::replace(&mut last, area) > area)
        .then(|| "lines in an area before those above".to_owned())
}

/// Whether each clip that `items` start ends among them, and no clip ends that they did not
/// start.
fn clips_balanced(items: &[crate::display::DisplayItem]) -> bool {
    use crate::display::DisplayItem;

    let mut open = 0usize;
    for item in items {
        match item {
            DisplayItem::PushClip { .. } => open += 1,
            DisplayItem::PopClip => match open.checked_sub(1) {
                Some(left) => open = left,
                None => return false,
            },
            _ => {}
        }
    }
    open == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Paragraph, RunFonts};
    use crate::testing::{book, minimal, with_multiplied_a};

    #[test]
    fn clips_are_balanced_where_each_ends_among_the_items_that_start_it() {
        use crate::display::{DisplayItem, Point};

        let push = DisplayItem::PushClip {
            at: Point {
                x: Pt(0.0),
                y: Pt(0.0),
            },
            width: Pt(1.0),
            height: Pt(1.0),
        };
        let pop = DisplayItem::PopClip;
        assert!(clips_balanced(&[]));
        assert!(clips_balanced(&[
            push.clone(),
            push.clone(),
            pop.clone(),
            pop.clone()
        ]));
        assert!(!clips_balanced(&[push.clone(), push.clone(), pop.clone()]));
        assert!(!clips_balanced(&[pop.clone(), push, pop]));
    }

    #[test]
    fn a_cluster_of_many_glyphs_gives_its_text_once() {
        // In this font each `A` is a cluster of 32 glyphs: the line's text, and its word,
        // hold each `A` once.
        let book = book(vec![with_multiplied_a(minimal(), 32)]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style).with_inlines([Inline::text("AA", style)]);
        let laid = lay_out(&book, &document, &paragraph, 1000.0);
        let line = laid.lines().first().expect("a line");
        assert_eq!(line.text(), "AA");
        let words: Vec<&str> = line.words().iter().map(Word::text).collect();
        assert_eq!(words, ["AA"]);
    }
}
