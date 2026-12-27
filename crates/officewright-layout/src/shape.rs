//! Shaping: turning a run of text in one face into positioned glyphs, with HarfRust. No
//! HarfRust type leaves this module.
//!
//! A run is shaped in the face's design units, left to right; the layout scales the
//! result to the font size when it places it.

// reason: the layout itself shapes text once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module call the shaper.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use harfrust::{
    Buffer, BufferFlags, Direction, Feature, Language, Script, ShapeOptions, ShapePlan, ShaperFont,
    Tag,
};
use officewright_core::Pt;
use officewright_font::{FontFace, GlyphId};

use crate::ir::{Ligatures, RunStyle};

/// A face prepared for shaping: the face, and HarfRust's view of the same bytes.
#[derive(Clone)]
pub(crate) struct ShapingFace {
    /// Tells faces apart in the shaping cache.
    id: u64,
    face: FontFace,
    /// `None` when HarfRust cannot read the face; its runs are shaped from the character
    /// map and the advances alone.
    font: Option<harfrust::Font>,
    /// Whether HarfRust shaped a run of the face into more glyphs than the layout keeps,
    /// a run with one cluster of more glyphs than that for its characters, or ran out of
    /// room for one ([`MAX_GLYPHS_PER_CHARACTER`]), or shaping a run of it took more work
    /// than the layout allows ([`WORK_PER_CHARACTER`]): its later runs are then shaped
    /// from the character map, without HarfRust, and the mark says why (0: not refused,
    /// else a [`Nominal`]). The face is loaded once for a layout and its copies share the
    /// mark, so every shaper of the layout sees it.
    refused: Arc<AtomicU8>,
    /// The lookups of its `GSUB` and `GPOS` tables and the subtables of its AAT tables,
    /// by which the shaper counts the work HarfRust does for its runs
    /// ([`crate::layout_tables::lookups`]).
    lookups: u64,
}

impl ShapingFace {
    /// The face.
    pub(crate) fn face(&self) -> &FontFace {
        &self.face
    }

    pub(crate) fn new(face: FontFace) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // A face whose layout tables would take HarfRust too much work is shaped as one
        // HarfRust cannot read (issue #255).
        let font = crate::layout_tables::within_budget(face.data(), face.index())
            .then(|| {
                // The bytes are shared with the face, not copied.
                let bytes: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(FaceBytes(face.clone()));
                harfrust::Font::new(harfrust::font::Blob::from(bytes), face.index())
            })
            .flatten();
        let lookups = crate::layout_tables::lookups(face.data(), face.index());
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            face,
            font,
            refused: Arc::new(AtomicU8::new(0)),
            lookups,
        }
    }

    /// Why the face's runs are shaped from the character map from now on, if they are.
    fn refused(&self) -> Option<Nominal> {
        match self.refused.load(Ordering::Relaxed) {
            0 => None,
            2 => Some(Nominal::FaceWork),
            _ => Some(Nominal::Tables),
        }
    }

    /// Shapes the face's later runs from the character map, for the reason `why`.
    fn refuse(&self, why: Nominal) {
        let code = match why {
            Nominal::FaceWork => 2,
            Nominal::Tables | Nominal::DocumentWork => 1,
        };
        self.refused.store(code, Ordering::Relaxed);
    }

    /// `face` as if HarfRust could not read it, for the tests of what the layout then does.
    #[cfg(test)]
    pub(crate) fn unreadable(face: FontFace) -> Self {
        Self {
            font: None,
            ..Self::new(face)
        }
    }
}

/// The canonical combining class of `ch` (Unicode's `ccc`), from HarfRust's tables: 0 for
/// characters that are not combining marks or that combine without reordering.
pub(crate) fn combining_class(ch: char) -> u8 {
    harfrust::unicode::combining_class(u32::from(ch))
}

/// A face's bytes, for HarfRust.
struct FaceBytes(FontFace);

impl AsRef<[u8]> for FaceBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.data()
    }
}

/// The OpenType features a run asks for, from its formatting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Features {
    /// Kerning, when the run's size reaches its kerning threshold (`w:kern`).
    pub(crate) kerning: bool,
    /// The ligatures of `w14:ligatures`.
    pub(crate) ligatures: Ligatures,
    /// Contextual alternates (`w14:cntxtAlts`).
    pub(crate) contextual_alternates: bool,
}

impl Features {
    /// The features a run of `style` asks for at `size`: kerning from the size its
    /// `w:kern` gives, the ligatures and contextual alternates it names.
    pub(crate) fn of(style: &RunStyle, size: Pt) -> Self {
        Self {
            kerning: style.kern_min().is_some_and(|min| size.0 >= min.0),
            ligatures: style.ligatures(),
            contextual_alternates: style.contextual_alternates(),
        }
    }

    /// The features as HarfRust takes them for a run in `script`. The kinds of ligatures
    /// of `w14:ligatures` are the OpenType features of the same names ([MS-DOCX]
    /// ST_Ligatures; ISO/IEC 14496-22): standard `liga`, contextual `clig`, historical
    /// `hlig`, discretionary `dlig`; contextual alternates (`calt`) are a setting of their
    /// own. The features a script needs (`ccmp`, `locl`, `mark`, `rlig` and the like)
    /// keep HarfRust's defaults.
    ///
    /// Word turns kerning, standard and contextual ligatures and contextual alternates off
    /// unless the run asks for them only in the scripts its standard shaping covers
    /// ([`STANDARD_SCRIPTS`]). Other scripts need
    /// some of them: Arabic fonts keep letter connections in `calt`, and Word kerns
    /// Arabic whatever the run says, so there those features keep HarfRust's defaults.
    /// The historical and discretionary ligatures follow the run in every script.
    fn opentype(self, script: Option<Script>) -> Vec<Feature> {
        let feature = |tag: &[u8; 4], on: bool| Feature::new(Tag::new(tag), u32::from(on), ..);
        let mut features = vec![
            feature(b"hlig", self.ligatures.historical()),
            feature(b"dlig", self.ligatures.discretional()),
        ];
        let standard = script.is_none_or(|script| STANDARD_SCRIPTS.contains(&script));
        if standard {
            features.extend([
                feature(b"kern", self.kerning),
                feature(b"liga", self.ligatures.standard()),
                feature(b"clig", self.ligatures.contextual()),
                feature(b"calt", self.contextual_alternates),
            ]);
        }
        features
    }
}

/// The most glyphs a run keeps for its characters, on average; a run the font shapes into
/// more is shaped nominally, and that is reported. HarfRust keeps up
/// to 256 glyphs a character, and at least 65,536 for a run, so a font whose layout tables
/// multiply glyphs could turn one character into tens of thousands, which every line and
/// page they are on would then hold (#403). Text in most fonts takes a few glyphs a
/// character, but Noto Sans Duployan takes about a hundred, so its runs are refused too
/// (#481). The bound limits what the layout keeps, not the time HarfRust takes to
/// shape the run before it is refused. Once a run of a face is refused, or has one cluster
/// of more glyphs than that for its characters, the face's later runs are shaped nominally
/// without HarfRust, so that only one run of it takes that time in a layout (#405).
const MAX_GLYPHS_PER_CHARACTER: usize = 32;

/// The most work the layout lets HarfRust do for each character of a run, the work
/// counted as the glyphs it shapes the run into times the lookups of the face's `GSUB`
/// and `GPOS` and the subtables of its AAT tables ([`Work`],
/// [`lookups`](crate::layout_tables::lookups)); a run that takes more is kept, but the
/// face's later runs are shaped nominally, and that is reported, so that a font whose
/// lookups each apply to glyphs it multiplies costs its time once (#405). The count is of
/// the glyphs HarfRust returns: a font that multiplies glyphs and joins them again before
/// the run ends takes more than it counts, bounded only by HarfRust's own limits (#405).
///
/// Real text takes far less, measured with HarfRust 0.16.0 (2026-12-14) in every face of
/// 954 font files (`tests/fonts`, `tests/fonts-word`, a Linux installation): sample texts
/// of 37 scripts at most 1,043 a character (Noto Serif Tibetan, 1,214 lookups); the marks
/// of each of those scripts without a base, and each mark repeated 50 times, at most 3,666
/// (U+0F77 or U+0F79 in Noto Serif Tibetan); the committed corpus at most 64 a character
/// in a run and 53 in a document; the Word documents of `corpus-ext/` at most 64 in
/// either. This is 4.47 times the largest. HarfRust 0.16.0 gives up on Noto Sans Duployan
/// before this counts its work (#481).
const WORK_PER_CHARACTER: u64 = 16_384;

/// The work any run may take however short it is, so that a short run in a face of many
/// lookups, whose glyphs a character are not yet averaged out, is not refused.
const RUN_WORK_FLOOR: u64 = 1 << 16;

/// The work a layout may take beyond [`WORK_PER_CHARACTER`] for each character HarfRust
/// has shaped: past it, every later run is shaped nominally, and that is reported, so
/// that many faces, or many runs each under their own floor, cannot add up to more work
/// than the count sees.
const DOCUMENT_WORK_FLOOR: u64 = 1 << 22;

/// The work `characters` characters may take, with `floor` on top.
fn allowance(characters: u64, floor: u64) -> u64 {
    characters
        .saturating_mul(WORK_PER_CHARACTER)
        .saturating_add(floor)
}

/// The non-breaking hyphen, U+2011, which a font that has no glyph for it draws with its
/// hyphen-minus, as Word does ([`hyphen_minus_for_non_breaking_hyphens`]).
pub(crate) const NON_BREAKING_HYPHEN: char = '\u{2011}';

/// The scripts in which kerning and the optional ligatures follow the run: those that
/// Microsoft's "standard" shaping covers (Latin, Greek, Cyrillic, Armenian, Georgian,
/// Runic and Ogham, "Developing OpenType Fonts for Standard Scripts"), and characters
/// common to scripts.
const STANDARD_SCRIPTS: [Script; 10] = [
    Script::LATIN,
    Script::GREEK,
    Script::CYRILLIC,
    Script::ARMENIAN,
    Script::GEORGIAN,
    Script::RUNIC,
    Script::OGHAM,
    Script::COMMON,
    Script::INHERITED,
    Script::UNKNOWN,
];

/// What a run of text is shaped as, apart from its face and text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ShapeRequest {
    pub(crate) features: Features,
    /// The script, as an ISO 15924 code such as `Latn`; `None` to take it from the text.
    pub(crate) script: Option<[u8; 4]>,
    /// The language, as a BCP 47 tag.
    pub(crate) language: Option<String>,
}

/// Why a run is shaped from the character map and the advances alone, without its
/// face's layout tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Nominal {
    /// HarfRust cannot read the face, or its layout tables make more glyphs than the
    /// layout keeps ([`MAX_GLYPHS_PER_CHARACTER`]).
    Tables,
    /// Shaping text in the face takes more work than the layout allows for the length of
    /// the text ([`WORK_PER_CHARACTER`]).
    FaceWork,
    /// Shaping the document's text has taken more work than the layout allows for its
    /// length ([`DOCUMENT_WORK_FLOOR`]): no run is given to HarfRust any more.
    DocumentWork,
}

/// A run of text shaped in one face, in the face's design units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShapedRun {
    glyphs: Vec<ShapedGlyph>,
    /// Why the run was shaped from the character map and advances alone, if it was.
    nominal: Option<Nominal>,
    /// How many glyphs the face's layout tables named that the face does not have; each
    /// was replaced by the missing-glyph shape.
    replaced: usize,
}

impl ShapedRun {
    /// A run without glyphs, shaped nominally or with `replaced` glyphs replaced, for
    /// the tests of what is reported about shaping.
    #[cfg(test)]
    pub(crate) fn for_tests(nominal: Option<Nominal>, replaced: usize) -> Self {
        Self {
            glyphs: Vec::new(),
            nominal,
            replaced,
        }
    }

    /// The glyphs, left to right.
    pub(crate) fn glyphs(&self) -> &[ShapedGlyph] {
        &self.glyphs
    }

    pub(crate) fn is_nominal(&self) -> bool {
        self.nominal.is_some()
    }

    /// Why the run is shaped nominally, if it is.
    pub(crate) fn nominal(&self) -> Option<Nominal> {
        self.nominal
    }

    pub(crate) fn replaced_glyphs(&self) -> usize {
        self.replaced
    }
}

/// A glyph of a shaped run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShapedGlyph {
    pub(crate) glyph: GlyphId,
    /// The byte offset in the run's text of the first character the glyph stands for.
    pub(crate) cluster: usize,
    pub(crate) x_advance: i32,
    pub(crate) x_offset: i32,
    pub(crate) y_offset: i32,
    /// Whether breaking the text at this glyph's cluster could shape the two sides
    /// differently, so that they must be shaped again.
    pub(crate) unsafe_to_break: bool,
}

/// Shapes runs and keeps the results, so that text that repeats (headers, list labels,
/// table headings) is shaped once per layout run.
pub(crate) struct Shaper {
    cache: HashMap<CacheKey, Arc<ShapedRun>>,
    /// HarfRust's plans: which lookups of a face a script, language and features use.
    /// Making one reads the face's layout tables, so each is made once.
    plans: Plans,
    /// About how many bytes the cache holds, by [`cost`].
    cached_bytes: usize,
    /// About how many bytes the cache holds at most; when a run would pass it, the cache
    /// starts empty again.
    capacity: usize,
    /// The work HarfRust has done for the layout.
    work: Work,
}

/// The work HarfRust has done for a layout, counted as the glyphs of each run it shaped
/// times the lookups of the run's face, and the characters of those runs (#405): of every
/// run, those the itemizer gives it to find where clusters start among them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Work {
    done: u64,
    characters: u64,
    /// The work passed what the layout allows for those characters: no run is given to
    /// HarfRust any more.
    over: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    face: u64,
    request: ShapeRequest,
    text: String,
}

impl Shaper {
    /// How many bytes the cache holds at most by default.
    pub(crate) const DEFAULT_CAPACITY: usize = 64 << 20;

    pub(crate) fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            cache: HashMap::new(),
            plans: Plans::default(),
            cached_bytes: 0,
            capacity,
            work: Work::default(),
        }
    }

    /// Shapes `text` in `face`, left to right.
    pub(crate) fn shape(
        &mut self,
        face: &ShapingFace,
        text: &str,
        request: &ShapeRequest,
    ) -> Arc<ShapedRun> {
        let key = CacheKey {
            face: face.id,
            request: request.clone(),
            text: text.to_owned(),
        };
        // A run kept before its face was refused is shaped again, nominally.
        if let Some(run) = self
            .cache
            .get(&key)
            .filter(|run| run.nominal.is_some() || face.refused().is_none())
        {
            return Arc::clone(run);
        }
        let run = Arc::new(shape(face, text, request, &mut self.plans, &mut self.work));
        let bytes = cost(&key, &run);
        if self.cached_bytes.saturating_add(bytes) > self.capacity {
            self.cache.clear();
            self.cached_bytes = 0;
        }
        if bytes <= self.capacity {
            self.cached_bytes += bytes;
            self.cache.insert(key, Arc::clone(&run));
        }
        run
    }
}

impl Shaper {
    /// The bytes of `text` at which a cluster starts when HarfRust shapes it in `face`,
    /// in order: a mark, a joiner or the rest of an Indic syllable is in the cluster of
    /// the character before it. `None` when HarfRust cannot read the face, or its runs are
    /// shaped nominally (`MAX_GLYPHS_PER_CHARACTER`): then no clusters are known. The run is
    /// not cached.
    pub(crate) fn cluster_starts(
        &mut self,
        face: &ShapingFace,
        text: &str,
        request: &ShapeRequest,
    ) -> Option<Vec<usize>> {
        let run = shape(face, text, request, &mut self.plans, &mut self.work);
        if run.nominal.is_some() {
            return None;
        }
        let mut starts: Vec<usize> = run.glyphs.iter().map(|glyph| glyph.cluster).collect();
        starts.sort_unstable();
        starts.dedup();
        Some(starts)
    }
}

/// About how many bytes a cache entry takes: its glyphs, the text and the language it
/// keeps, and the key, the run and the map slot themselves.
fn cost(key: &CacheKey, run: &ShapedRun) -> usize {
    const ENTRY: usize = std::mem::size_of::<CacheKey>()
        + std::mem::size_of::<ShapedRun>()
        + std::mem::size_of::<Arc<ShapedRun>>()
        + 2 * std::mem::size_of::<usize>();
    let language = key.request.language.as_ref().map_or(0, String::len);
    run.glyphs
        .len()
        .saturating_mul(std::mem::size_of::<ShapedGlyph>())
        .saturating_add(key.text.len())
        .saturating_add(language)
        .saturating_add(ENTRY)
}

/// Shaping plans by face, script, language and features.
#[derive(Default)]
struct Plans {
    plans: HashMap<PlanKey, Arc<ShapePlan>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PlanKey {
    face: u64,
    script: Option<Script>,
    language: Option<String>,
    features: Features,
}

impl Plans {
    /// The most plans kept; a layout run has a few per face, so this is reached only by
    /// documents with very many faces or languages, which then start afresh.
    const CAPACITY: usize = 1024;

    fn plan(
        &mut self,
        key: PlanKey,
        font: &harfrust::Font,
        language: Option<&Language>,
        features: &[Feature],
    ) -> Arc<ShapePlan> {
        if let Some(plan) = self.plans.get(&key) {
            return Arc::clone(plan);
        }
        if self.plans.len() >= Self::CAPACITY {
            self.plans.clear();
        }
        let plan = Arc::new(ShapePlan::new(
            font,
            Direction::LeftToRight,
            key.script,
            language,
            features,
        ));
        self.plans.insert(key, Arc::clone(&plan));
        plan
    }
}

#[cfg(test)]
thread_local! {
    /// How many runs this thread has given HarfRust to shape, for the tests.
    pub(crate) static HARFRUST_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many of them HarfRust stopped for want of room or work, for the tests.
    pub(crate) static HARFRUST_STOPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The most characters HarfRust is given at once: a longer run is shaped in pieces, each
/// counted against the work it may take before the next is shaped, so that a face whose
/// lookups each apply to glyphs it multiplies costs one piece, not a run of 4,096 bytes
/// (#405). Each piece is shaped with the characters around it as context; where HarfRust
/// says glyphs at a cut would have come out otherwise had the text been shaped whole, the
/// words on either side are shaped again together. Measured with HarfRust 0.16.0 on the
/// sample texts of 37 scripts in every face of 954 font files that covers them
/// (2026-12-14), runs shaped in pieces of 256 characters came out as shaped whole.
const PIECE_CHARACTERS: usize = 256;

/// Shapes without the cache of runs: nominally for a face that is refused, and refusing a
/// face the run of which HarfRust shapes into more glyphs than the layout keeps, has one
/// cluster of more glyphs than that for its characters, or does not fit in HarfRust's
/// room. A run longer than [`PIECE_CHARACTERS`] is shaped in pieces; a piece refused
/// makes the whole run nominal.
fn shape(
    face: &ShapingFace,
    text: &str,
    request: &ShapeRequest,
    plans: &mut Plans,
    work: &mut Work,
) -> ShapedRun {
    if let Some(why) = face.refused() {
        return shape_nominal(&face.face, text, why);
    }
    let Some(font) = face.font.as_ref() else {
        return shape_nominal(&face.face, text, Nominal::Tables);
    };
    let pieces = pieces(text);
    let several = pieces.len() > 1;
    // A code that is not a script would keep the script from being guessed from the text;
    // the pieces of a run take the script guessed from the whole of it.
    let mut script = request
        .script
        .and_then(|code| Script::from_iso15924_tag(Tag::new(&code)))
        .filter(|script| *script != Script::UNKNOWN);
    if several && script.is_none() {
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        script = buffer.script();
    }
    let mut glyphs = Vec::new();
    let mut replaced = 0;
    let mut edges = Vec::new();
    for range in &pieces {
        match shape_piece(
            face,
            font,
            text,
            range.clone(),
            (request, script, several),
            plans,
            work,
        ) {
            Ok(piece) => {
                if glyphs.is_empty() {
                    glyphs = piece.glyphs;
                } else {
                    glyphs.extend(piece.glyphs);
                }
                replaced += piece.replaced;
                edges.push(piece.unsafe_edges);
            }
            Err(why) => return shape_nominal(&face.face, text, why),
        }
    }
    // Where a glyph at either side of a cut is unsafe to put next to the other piece's,
    // the last word before the cut and the first after it are shaped again together.
    for (index, pair) in pieces.windows(2).enumerate() {
        let (Some(left), Some(right)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let unsafe_cut = edges.get(index).is_some_and(|(_, last)| *last)
            || edges.get(index + 1).is_some_and(|(first, _)| *first);
        if !unsafe_cut {
            continue;
        }
        let window = seam(text, left.clone(), right.clone());
        let Ok(again) = shape_piece(
            face,
            font,
            text,
            window.clone(),
            (request, script, true),
            plans,
            work,
        ) else {
            continue;
        };
        let from = glyphs.partition_point(|glyph: &ShapedGlyph| glyph.cluster < window.start);
        let to = glyphs.partition_point(|glyph: &ShapedGlyph| glyph.cluster < window.end);
        glyphs.splice(from..to, again.glyphs);
    }
    // The run may be kept as long as the layout; the spare room its pieces were gathered in
    // is given back.
    if several {
        glyphs.shrink_to_fit();
    }
    ShapedRun {
        glyphs,
        nominal: None,
        replaced,
    }
}

/// The byte ranges of `text` shaped at once: the whole text, or pieces of at most
/// [`PIECE_CHARACTERS`] characters, each ending after its last white space that a
/// character which does not attach follows, else before its last such character; a piece
/// is longer only where no such character comes sooner. Characters that attach are those
/// the itemizer keeps with the one before ([`crate::itemize::attaches`]) and those of the
/// line-break class of combining marks, such as the vowel signs of Indic scripts; a cut
/// is never made after a zero-width joiner.
fn pieces(text: &str) -> Vec<std::ops::Range<usize>> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let cuttable = |at: usize| {
        let (Some(&(_, before)), Some(&(_, next))) = (chars.get(at.wrapping_sub(1)), chars.get(at))
        else {
            return false;
        };
        before != '\u{200D}'
            && !crate::itemize::attaches(next)
            && unicode_linebreak::break_property(u32::from(next))
                != unicode_linebreak::BreakClass::CombiningMark
    };
    let mut ranges = Vec::new();
    let mut start = 0;
    while chars.len().saturating_sub(start) > PIECE_CHARACTERS {
        let limit = start + PIECE_CHARACTERS;
        let mut after_space = None;
        let mut any = None;
        for at in (start + 1)..=limit {
            if !cuttable(at) {
                continue;
            }
            any = Some(at);
            if chars.get(at - 1).is_some_and(|(_, ch)| ch.is_whitespace()) {
                after_space = Some(at);
            }
        }
        let Some(at) = after_space
            .or(any)
            .or_else(|| (limit..chars.len()).find(|&at| cuttable(at)))
        else {
            break;
        };
        let (Some(&(from, _)), Some(&(to, _))) = (chars.get(start), chars.get(at)) else {
            break;
        };
        ranges.push(from..to);
        start = at;
    }
    ranges.push(chars.get(start).map_or(text.len(), |(at, _)| *at)..text.len());
    ranges
}

/// The bytes shaped again at the cut between pieces `left` and `right`: from the start of
/// the last word of `left` to the end of the first word of `right`, words being parted by
/// white space; the whole of a piece that has none.
fn seam(
    text: &str,
    left: std::ops::Range<usize>,
    right: std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    let before = text.get(left.clone()).unwrap_or_default();
    let trimmed = before.trim_end_matches(char::is_whitespace);
    let start = trimmed
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(left.start, |(at, ch)| left.start + at + ch.len_utf8());
    let after = text.get(right.clone()).unwrap_or_default();
    let leading = after.len() - after.trim_start_matches(char::is_whitespace).len();
    let end = after
        .get(leading..)
        .unwrap_or_default()
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(right.end, |(at, _)| right.start + leading + at);
    start..end
}

/// A piece of a run as HarfRust shapes it.
struct Piece {
    glyphs: Vec<ShapedGlyph>,
    replaced: usize,
    /// Whether its first and its last glyph are unsafe to put next to another piece's.
    unsafe_edges: (bool, bool),
}

/// Shapes the bytes `range` of `text` with the characters around them as context, the
/// run's beginning or end where it is one, counting HarfRust's work in `work`; `several`
/// when the run is shaped in pieces. `Err` says why the piece, and so its run, is shaped
/// nominally.
fn shape_piece(
    face: &ShapingFace,
    font: &harfrust::Font,
    text: &str,
    range: std::ops::Range<usize>,
    (request, script, several): (&ShapeRequest, Option<Script>, bool),
    plans: &mut Plans,
    work: &mut Work,
) -> Result<Piece, Nominal> {
    if let Some(why) = face.refused() {
        return Err(why);
    }
    if work.over {
        return Err(Nominal::DocumentWork);
    }
    let part = text.get(range.clone()).unwrap_or_default();
    // Before HarfRust runs: every character makes a glyph at least, which each lookup may
    // visit, so a piece that would take more than its allowance even so is not given to
    // HarfRust, nor one that would take the layout past its own.
    let characters = u64::try_from(part.chars().count()).unwrap_or(u64::MAX);
    let least = characters.saturating_mul(face.lookups);
    if least > allowance(characters, RUN_WORK_FLOOR) {
        face.refuse(Nominal::FaceWork);
        return Err(Nominal::FaceWork);
    }
    let layout = allowance(
        work.characters.saturating_add(characters),
        DOCUMENT_WORK_FLOOR,
    );
    if work.done.saturating_add(least) > layout {
        work.over = true;
        return Err(Nominal::DocumentWork);
    }
    let mut buffer = Buffer::new();
    buffer.push_str(part);
    buffer.set_direction(Direction::LeftToRight);
    // The layout splits text into runs where the face, script or formatting changes, and
    // shapes each one with no context beyond it; a piece has the run's text around it.
    let mut flags = BufferFlags::empty();
    if range.start == 0 {
        flags |= BufferFlags::BEGINNING_OF_TEXT;
    } else {
        buffer.set_pre_context(text.get(..range.start).unwrap_or_default());
    }
    if range.end >= text.len() {
        flags |= BufferFlags::END_OF_TEXT;
    } else {
        buffer.set_post_context(text.get(range.end..).unwrap_or_default());
    }
    if several {
        flags |= BufferFlags::PRODUCE_UNSAFE_TO_CONCAT;
    }
    buffer.set_flags(flags);
    let language = request
        .language
        .as_deref()
        .and_then(|tag| Language::from_str(tag).ok());
    buffer.set_script(script);
    buffer.set_language(language.clone());
    // Fills in the script from the text when the request does not give one.
    buffer.guess_segment_properties();
    let features = request.features.opentype(buffer.script());
    let shaper = ShaperFont::new(font);
    let key = PlanKey {
        face: face.id,
        script: buffer.script(),
        language: request.language.clone(),
        features: request.features,
    };
    let plan = plans.plan(key, font, language.as_ref(), &features);
    let options = ShapeOptions::new().features(&features).plan(Some(&plan));
    #[cfg(test)]
    HARFRUST_CALLS.with(|calls| calls.set(calls.get() + 1));
    if harfrust::shape(&shaper, &mut buffer, options).is_err() {
        // HarfRust refuses a buffer only for reasons this code rules out (no direction,
        // a plan for another script); shaping nominally keeps the text all the same.
        return Err(Nominal::Tables);
    }
    // The work HarfRust did: each glyph it returns, which each lookup may have visited.
    let done = u64::try_from(buffer.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(face.lookups);
    work.done = work.done.saturating_add(done);
    work.characters = work.characters.saturating_add(characters);
    if work.done > allowance(work.characters, DOCUMENT_WORK_FLOOR) {
        work.over = true;
    }
    if !buffer.allocation_successful() {
        #[cfg(test)]
        HARFRUST_STOPPED.with(|stopped| stopped.set(stopped.get() + 1));
        // The font made HarfRust run out of room: more than 256 glyphs per character or
        // more than 4096 lookup steps per character (at least 65536 of each). The buffer
        // then holds a half-substituted state, so the run is shaped nominally.
        face.refuse(Nominal::Tables);
        return Err(Nominal::Tables);
    }
    if buffer.len()
        > part
            .chars()
            .count()
            .saturating_mul(MAX_GLYPHS_PER_CHARACTER)
    {
        face.refuse(Nominal::Tables);
        return Err(Nominal::Tables);
    }
    // One cluster past the bound: the piece is kept, as it is within the bound on
    // average, but HarfRust has done that work for it, so the face's later runs are shaped
    // without HarfRust.
    if crowded_cluster(buffer.glyph_infos(), part) {
        face.refuse(Nominal::Tables);
    }
    // A piece past its allowance is kept, as HarfRust has done its work, but the face's
    // later runs and pieces are shaped without HarfRust.
    if done > allowance(characters, RUN_WORK_FLOOR) {
        face.refuse(Nominal::FaceWork);
    }
    let infos = buffer.glyph_infos();
    let unsafe_edges = (
        infos
            .first()
            .is_some_and(harfrust::GlyphInfo::unsafe_to_concat),
        infos
            .last()
            .is_some_and(harfrust::GlyphInfo::unsafe_to_concat),
    );
    let raw = infos
        .iter()
        .zip(buffer.glyph_positions())
        .map(|(info, position)| RawGlyph {
            id: info.glyph_id,
            cluster: info.cluster,
            x_advance: position.x_advance,
            x_offset: position.x_offset,
            y_offset: position.y_offset,
            unsafe_to_break: info.unsafe_to_break(),
        });
    let (mut glyphs, replaced) = place(raw, face.face.glyph_count(), part.len());
    for glyph in &mut glyphs {
        glyph.cluster += range.start;
    }
    hyphen_minus_for_non_breaking_hyphens(&face.face, text, &mut glyphs);
    Ok(Piece {
        glyphs,
        replaced,
        unsafe_edges,
    })
}

/// Whether a cluster of `infos`, shaped from `text`, has more glyphs than
/// [`MAX_GLYPHS_PER_CHARACTER`] for each of its characters: one character among many can
/// turn into tens of thousands of glyphs while the run stays under the bound on average.
fn crowded_cluster(infos: &[harfrust::GlyphInfo], text: &str) -> bool {
    let mut clusters: Vec<usize> = infos.iter().map(|info| info.cluster as usize).collect();
    clusters.sort_unstable();
    let mut rest = clusters.as_slice();
    while let Some(&start) = rest.first() {
        let count = rest.iter().take_while(|&&cluster| cluster == start).count();
        rest = rest.get(count..).unwrap_or_default();
        let end = rest.first().copied().unwrap_or(text.len());
        let characters = text
            .get(start..end)
            .map_or(1, |part| part.chars().count().max(1));
        if count > characters.saturating_mul(MAX_GLYPHS_PER_CHARACTER) {
            return true;
        }
    }
    false
}

/// A glyph as HarfRust returns it, before it is checked against the face.
struct RawGlyph {
    id: u32,
    cluster: u32,
    x_advance: i32,
    x_offset: i32,
    y_offset: i32,
    unsafe_to_break: bool,
}

/// Turns HarfRust's glyphs into the run's: a glyph id the face does not have becomes the
/// missing-glyph shape and is counted, and a cluster stays within the text.
fn place(
    raw: impl Iterator<Item = RawGlyph>,
    glyph_count: u16,
    text_len: usize,
) -> (Vec<ShapedGlyph>, usize) {
    let mut replaced = 0;
    let glyphs = raw
        .map(|raw| {
            let glyph = u16::try_from(raw.id)
                .ok()
                .filter(|id| *id < glyph_count)
                .map_or_else(
                    || {
                        replaced += 1;
                        GlyphId::NOTDEF
                    },
                    GlyphId::new,
                );
            ShapedGlyph {
                glyph,
                cluster: usize::try_from(raw.cluster)
                    .unwrap_or(text_len)
                    .min(text_len),
                x_advance: raw.x_advance,
                x_offset: raw.x_offset,
                y_offset: raw.y_offset,
                unsafe_to_break: raw.unsafe_to_break,
            }
        })
        .collect();
    (glyphs, replaced)
}

/// Draws each non-breaking hyphen of `text` that `face` has no glyph for with the face's
/// hyphen-minus, at its advance, as Word does (E-justify-nbsp-14 and -15, cases 02, 05 and
/// 08; #719), where HarfRust would take the face's U+2010 or its missing-glyph shape; the
/// text stays U+2011, which no line ends after. Only the first glyph of the hyphen's
/// cluster is drawn so, a mark after it keeping its own; the offsets HarfRust gave stay.
/// A symbol font is left as it is: the itemizer leaves U+2011 in one only when no font
/// has it, and reports that the missing-glyph shape is drawn, which it then is.
fn hyphen_minus_for_non_breaking_hyphens(face: &FontFace, text: &str, glyphs: &mut [ShapedGlyph]) {
    if !text.contains(NON_BREAKING_HYPHEN)
        || face.glyph_id(NON_BREAKING_HYPHEN).is_some()
        || face.is_symbol()
    {
        return;
    }
    let Some(hyphen) = face.glyph_id('-') else {
        return;
    };
    let advance = face.advance_width(hyphen).map_or(0, i32::from);
    let mut previous = None;
    for glyph in glyphs {
        let first = previous != Some(glyph.cluster);
        previous = Some(glyph.cluster);
        let at_hyphen = text
            .get(glyph.cluster..)
            .is_some_and(|rest| rest.starts_with(NON_BREAKING_HYPHEN));
        if first && at_hyphen {
            glyph.glyph = hyphen;
            glyph.x_advance = advance;
        }
    }
}

/// Shapes from the character map and the advances alone: one glyph per character, the
/// missing-glyph shape for a character the face does not map.
fn shape_nominal(face: &FontFace, text: &str, why: Nominal) -> ShapedRun {
    let map = face.char_map();
    let mut glyphs: Vec<ShapedGlyph> = text
        .char_indices()
        .map(|(cluster, ch)| {
            let glyph = map.map(ch).unwrap_or(GlyphId::NOTDEF);
            ShapedGlyph {
                glyph,
                cluster,
                x_advance: face.advance_width(glyph).map_or(0, i32::from),
                x_offset: 0,
                y_offset: 0,
                unsafe_to_break: false,
            }
        })
        .collect();
    hyphen_minus_for_non_breaking_hyphens(face, text, &mut glyphs);
    ShapedRun {
        glyphs,
        nominal: Some(why),
        replaced: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The font crate's own test font: glyphs 0 `.notdef`, 1 space, 2 `A`, 3 acute and
    /// 4 `Á`, advances 500, 250, 600, 300 and 600.
    fn minimal() -> FontFace {
        let data = include_bytes!("../../officewright-font/tests/data/minimal.ttf");
        FontFace::from_bytes(data.to_vec(), 0).expect("the test font")
    }

    fn ids(run: &ShapedRun) -> Vec<(u16, usize, i32)> {
        run.glyphs()
            .iter()
            .map(|glyph| (glyph.glyph.to_u16(), glyph.cluster, glyph.x_advance))
            .collect()
    }

    #[test]
    fn a_face_harfrust_cannot_read_is_shaped_from_its_character_map() {
        let face = minimal();
        let run = shape_nominal(&face, "A \u{C1}B", Nominal::Tables);
        assert!(run.is_nominal());
        // B is not in the font: the missing-glyph shape, with its advance.
        assert_eq!(
            ids(&run),
            [(2, 0, 600), (1, 1, 250), (4, 2, 600), (0, 4, 500)]
        );

        let without_layout = ShapingFace::unreadable(face.clone());
        let shaped = shape(
            &without_layout,
            "A",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(shaped.is_nominal());
        let with_layout = ShapingFace::new(face);
        let shaped = shape(
            &with_layout,
            "A \u{C1}",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(!shaped.is_nominal());
        assert_eq!(ids(&shaped), [(2, 0, 600), (1, 1, 250), (4, 2, 600)]);
        assert_eq!(shaped.replaced_glyphs(), 0);
    }

    #[test]
    fn a_font_s_dmap_is_not_read_as_word_does_not_read_it() {
        // A `DMAP` table (the layout of `cmap`) that maps A to glyph 4, Á. Word maps
        // characters through `cmap` only (its reference of `E-dmap-font.docx`), and so does
        // the shaper: A stays glyph 2.
        let be =
            |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
        // Format 4 with two segments, A and the closing U+FFFF: endCode, a pad, startCode,
        // idDelta, idRangeOffset.
        let subtable = be(&[
            4,
            32,
            0,
            4,
            4,
            1,
            0,
            0x41,
            0xFFFF,
            0,
            0x41,
            0xFFFF,
            4_u16.wrapping_sub(0x41),
            1,
            0,
            0,
        ]);
        let mut dmap = be(&[0, 1, 3, 1, 0, 12]);
        dmap.extend(subtable);
        let font = crate::testing::with_table(crate::testing::minimal(), b"DMAP", &dmap);
        let face = crate::testing::face(font);
        assert_eq!(face.glyph_id('A'), Some(GlyphId::new(2)));
        let shaped = shape(
            &ShapingFace::new(face),
            "A",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(!shaped.is_nominal());
        assert_eq!(ids(&shaped), [(2, 0, 600)]);
    }

    #[test]
    fn a_run_of_more_glyphs_than_any_writing_system_needs_is_shaped_nominally() {
        // Issue #403: a font whose layout tables turn `A` into 1,000 glyphs. No writing
        // system needs that many glyphs a character, so the run is shaped from the
        // character map: one glyph, the run marked nominal, which the itemizer reports.
        let multiplied = |copies: u16| {
            let data = crate::testing::with_multiplied_a(crate::testing::minimal(), copies);
            ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"))
        };
        let run = shape(
            &multiplied(1000),
            "A",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(run.is_nominal());
        assert_eq!(ids(&run), [(2, 0, 600)]);
        // Up to the bound, the font's glyphs are kept: 32 of `A`, and 64 for two.
        let face = multiplied(32);
        let run = shape(
            &face,
            "A",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(!run.is_nominal());
        assert_eq!(run.glyphs().len(), 32);
        let run = shape(
            &face,
            "AA",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(run.glyphs().len(), 64);
        let run = shape(
            &multiplied(33),
            "A",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(run.is_nominal());
        // Characters are counted, not bytes: `AÁ` is three bytes, and 65 glyphs are more
        // than 32 for each of its two characters.
        let run = shape(
            &multiplied(64),
            "AÁ",
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(run.is_nominal());
    }

    #[test]
    fn a_face_refused_once_shapes_its_later_runs_nominally() {
        // Issue #405: HarfRust takes its time over a run before the layout refuses it, so
        // the later runs of a face refused once are shaped nominally, whatever they hold.
        let multiplied = |copies: u16| {
            let data = crate::testing::with_multiplied_a(crate::testing::minimal(), copies);
            ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"))
        };
        let request = ShapeRequest::default();
        let spaces = "   ";
        // A face of its own has its spaces shaped by HarfRust.
        assert!(
            !Shaper::new()
                .shape(&multiplied(64), spaces, &request)
                .is_nominal()
        );
        // `A` turns into 64 glyphs: alone, more than the layout keeps.
        let face = multiplied(64);
        let mut shaper = Shaper::new();
        assert!(shaper.shape(&face, "A", &request).is_nominal());
        let later = shaper.shape(&face, spaces, &request);
        assert!(later.is_nominal());
        assert_eq!(later.glyphs().len(), 3);
        // Its clusters are not known either, to any shaper, and another face is shaped as
        // before.
        assert_eq!(Shaper::new().cluster_starts(&face, spaces, &request), None);
        let other = ShapingFace::new(minimal());
        assert!(!shaper.shape(&other, spaces, &request).is_nominal());
        // Among nine spaces, 73 glyphs for ten characters: the run is kept, but its `A` is
        // one cluster of 64 glyphs, so the face's later runs are nominal.
        let face = multiplied(64);
        let among = shaper.shape(&face, "A         ", &request);
        assert!(!among.is_nominal());
        assert_eq!(among.glyphs().len(), 73);
        assert!(shaper.shape(&face, spaces, &request).is_nominal());
        // A run HarfRust runs out of room for: `AAA` in 90,000 glyphs, past the 65,536 it
        // holds for a short run.
        let face = multiplied(30_000);
        assert!(shaper.shape(&face, "AAA", &request).is_nominal());
        assert!(shaper.shape(&face, spaces, &request).is_nominal());
        // Characters are counted, not bytes: `A` and its combining circumflex are one
        // cluster of two characters in three bytes, and 65 glyphs are more than 32 for
        // each of the two characters.
        let face = multiplied(64);
        assert!(!shaper.shape(&face, "A\u{302}  ", &request).is_nominal());
        assert!(shaper.shape(&face, spaces, &request).is_nominal());
        // A run cached before its face was refused is shaped again, nominally.
        let face = multiplied(64);
        assert!(!shaper.shape(&face, spaces, &request).is_nominal());
        assert!(shaper.shape(&face, "A", &request).is_nominal());
        assert!(shaper.shape(&face, spaces, &request).is_nominal());
    }

    #[test]
    fn harfrust_stops_a_run_whose_glyphs_every_lookup_takes_in_turn() {
        // Issue #405: `A` turns into 240 glyphs, which 2,000 lookups then substitute in
        // turn. HarfRust 0.16.0 stops the run once it has spent its work budget, so the
        // run costs a bounded time; 0.16.2 grants more work for each character and
        // applies every lookup to every glyph, which takes 80 s for a run of 4,096 `A`s.
        // The layout refuses the run either way, as it holds more glyphs than it keeps,
        // so this asks HarfRust's own verdict.
        let data =
            crate::testing::with_multiplied_a_and_swaps(crate::testing::minimal(), 240, 2_000);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        let before = HARFRUST_STOPPED.with(std::cell::Cell::get);
        let run = shape(
            &face,
            &"A".repeat(40),
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert!(run.is_nominal());
        assert_eq!(HARFRUST_STOPPED.with(std::cell::Cell::get), before + 1);
    }

    #[test]
    fn a_face_whose_run_takes_more_work_than_its_length_allows_is_shaped_nominally_after() {
        // Issue #405: `A` turns into 30 glyphs, under the 32 a character the layout keeps,
        // and 2,000 lookups each visit them all. HarfRust shapes the run to the end, but
        // its 1,200 glyphs times 2,001 lookups pass what 40 characters may take: the run
        // is kept, as HarfRust has done the work, and the face's later runs are shaped
        // without HarfRust.
        let data =
            crate::testing::with_multiplied_a_and_swaps(crate::testing::minimal(), 30, 2_000);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        assert_eq!(face.lookups, 2_001);
        let request = ShapeRequest::default();
        let mut shaper = Shaper::new();
        let first = shaper.shape(&face, &"A".repeat(40), &request);
        assert_eq!(first.nominal(), None);
        assert_eq!(first.glyphs().len(), 1_200);
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let later = shaper.shape(&face, "AA", &request);
        assert_eq!(later.nominal(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls);
        // The layout's own work is still within what it allows: another face is shaped.
        let other = ShapingFace::new(minimal());
        assert_eq!(shaper.shape(&other, "AA", &request).nominal(), None);
        // A run of a few characters in the same font takes no more than any run may.
        let fresh = ShapingFace::new(
            FontFace::from_bytes(
                crate::testing::with_multiplied_a_and_swaps(crate::testing::minimal(), 30, 2_000),
                0,
            )
            .expect("the test font"),
        );
        assert_eq!(Shaper::new().shape(&fresh, "A", &request).nominal(), None);
        assert_eq!(fresh.refused(), None);
    }

    #[test]
    fn a_run_whose_lookups_alone_pass_its_allowance_is_not_given_to_harfrust() {
        // Every character makes a glyph at least: a face of more lookups than a run may
        // take for each of its characters is refused before HarfRust runs.
        let data = crate::testing::with_multiplied_a(crate::testing::minimal(), 2);
        let mut face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        face.lookups = WORK_PER_CHARACTER + RUN_WORK_FLOOR / 10 + 1;
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let run = shape(
            &face,
            &"A".repeat(10),
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(run.nominal(), Some(Nominal::FaceWork));
        assert_eq!(face.refused(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls);
    }

    #[test]
    fn past_the_layout_s_work_no_run_is_given_to_harfrust() {
        // `A` makes two glyphs in a face of one lookup. A layout that has done all the
        // work its characters allow gives HarfRust no run any more, in any face, once a
        // run would pass it, and reports why.
        let data = crate::testing::with_multiplied_a(crate::testing::minimal(), 2);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        let request = ShapeRequest::default();
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let mut work = Work {
            done: allowance(1, DOCUMENT_WORK_FLOOR),
            ..Work::default()
        };
        let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), Some(Nominal::DocumentWork));
        assert!(work.over);
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls);
        let other = ShapingFace::new(minimal());
        let run = shape(&other, "B", &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), Some(Nominal::DocumentWork));
        // A run that takes the layout past it is kept, as HarfRust has done its work, and
        // the later ones are not shaped: one lookup short of the allowance, `A` makes two.
        let mut work = Work {
            done: allowance(1, DOCUMENT_WORK_FLOOR) - 1,
            ..Work::default()
        };
        let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), None);
        assert!(work.over);
        let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), Some(Nominal::DocumentWork));
        // The face itself is not refused: another layout shapes it.
        assert_eq!(face.refused(), None);
    }

    /// A face in which `A` makes `copies` glyphs, of `lookups` lookups, all but one of
    /// which HarfRust skips for text of `A`s alone: its work counts far more than it takes.
    /// Past the 16,384 lookups of `GSUB` that the check of the layout tables lets a test
    /// font have, the rest are subtables of a `kerx` table, which kern nothing.
    fn counted_face(copies: u16, lookups: u64) -> ShapingFace {
        let kerx = lookups.saturating_sub(16_384);
        let unused = u16::try_from(lookups - kerx - 1).expect("fewer lookups");
        let mut data = crate::testing::with_multiplied_a_and_unused_lookups(
            crate::testing::minimal(),
            copies,
            unused,
        );
        if kerx > 0 {
            // A `kerx` table of `kerx` subtables of format 0 without pairs, 28 bytes each.
            let mut table = vec![0, 2, 0, 0, 0, 0, 0, 0];
            for _ in 0..kerx {
                table.extend(28u32.to_be_bytes());
                table.extend([0; 24]);
            }
            data = crate::testing::with_table(data, b"kerx", &table);
        }
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        assert_eq!((face.lookups, face.refused()), (lookups, None));
        face
    }

    #[test]
    fn the_layout_s_allowance_grows_with_the_characters_it_shapes() {
        // Issue #405: runs that each take just under their characters' allowance never
        // take the layout past its own, however many there are, as a document of long
        // text in a face of many lookups does.
        let face = counted_face(1, WORK_PER_CHARACTER - 1);
        let text = "A".repeat(100);
        let mut work = Work::default();
        for _ in 0..10 {
            let run = shape(
                &face,
                &text,
                &ShapeRequest::default(),
                &mut Plans::default(),
                &mut work,
            );
            assert_eq!(run.nominal(), None);
        }
        // Almost four times the floor's worth of work, and the layout is not past its
        // allowance.
        assert!(work.done > 3 * DOCUMENT_WORK_FLOOR, "{work:?}");
        assert!(!work.over, "{work:?}");
        assert_eq!(face.refused(), None);
    }

    #[test]
    fn a_run_that_takes_exactly_its_allowance_keeps_its_face() {
        // Issue #405: 64 `A`s in a face of as many lookups as make their work exactly
        // their allowance are shaped, before and after HarfRust runs; one more `A` passes
        // it before HarfRust runs.
        let lookups = WORK_PER_CHARACTER + RUN_WORK_FLOOR / 64;
        let face = counted_face(1, lookups);
        let request = ShapeRequest::default();
        let mut work = Work::default();
        let run = shape(
            &face,
            &"A".repeat(64),
            &request,
            &mut Plans::default(),
            &mut work,
        );
        assert_eq!(run.nominal(), None);
        assert_eq!(work.done, allowance(64, RUN_WORK_FLOOR));
        assert_eq!(face.refused(), None);
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let run = shape(
            &face,
            &"A".repeat(65),
            &request,
            &mut Plans::default(),
            &mut work,
        );
        assert_eq!(run.nominal(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls);
    }

    #[test]
    fn a_non_breaking_hyphen_a_face_lacks_takes_its_hyphen_minus() {
        // Issue #719: Word draws U+2011 of a font without it with the font's hyphen-minus.
        // The test font with its `A` (600 units) mapped from U+002D instead.
        let dash = FontFace::from_bytes(crate::testing::with_hyphen(crate::testing::minimal()), 0)
            .expect("the test font");
        let face = ShapingFace::new(dash.clone());
        let run = Shaper::new().shape(&face, "\u{2011}\u{2011}", &ShapeRequest::default());
        assert_eq!(ids(&run), [(2, 0, 600), (2, 3, 600)]);
        // Shaped nominally too.
        assert_eq!(
            ids(&shape_nominal(&dash, "\u{2011}", Nominal::Tables)),
            [(2, 0, 600)]
        );
        // A face with a glyph of its own for U+2011 keeps it, though it has a hyphen-minus
        // (its `A`), and one with neither draws its missing-glyph shape.
        let own = ShapingFace::new(
            FontFace::from_bytes(
                crate::testing::with_hyphen(crate::testing::with_non_breaking_hyphen(
                    crate::testing::minimal(),
                )),
                0,
            )
            .expect("the test font"),
        );
        let run = Shaper::new().shape(&own, "\u{2011}", &ShapeRequest::default());
        assert_eq!(ids(&run), [(4, 0, 600)]);
        let run = Shaper::new().shape(
            &ShapingFace::new(minimal()),
            "\u{2011}",
            &ShapeRequest::default(),
        );
        assert_eq!(ids(&run)[0].0, 0);
        // A mark after the hyphen keeps its own glyph (`Á`, glyph 4, mapped from U+0301).
        let marked = ShapingFace::new(
            FontFace::from_bytes(
                crate::testing::with_combining_acute(crate::testing::with_hyphen(
                    crate::testing::minimal(),
                )),
                0,
            )
            .expect("the test font"),
        );
        let run = Shaper::new().shape(&marked, "\u{2011}\u{301}", &ShapeRequest::default());
        let glyphs: Vec<u16> = ids(&run).iter().map(|glyph| glyph.0).collect();
        assert_eq!(glyphs, [2, 4]);
        // A symbol font with a code 2D keeps its missing-glyph shape for U+2011: its code 2D
        // need not be a hyphen.
        let symbol = ShapingFace::new(
            FontFace::from_bytes(
                crate::testing::with_symbol_hyphen(crate::testing::minimal()),
                0,
            )
            .expect("the test font"),
        );
        assert!(symbol.face().is_symbol());
        let run = Shaper::new().shape(&symbol, "\u{2011}", &ShapeRequest::default());
        assert_eq!(ids(&run)[0].0, 0);
    }

    #[test]
    fn a_long_run_is_cut_after_white_space_and_never_before_a_mark() {
        // Issue #405: a run of up to `PIECE_CHARACTERS` is one piece.
        let short = "a".repeat(PIECE_CHARACTERS);
        assert_eq!(pieces(&short), vec![0..short.len()]);
        // Words of nine letters and a space: each piece ends after its last space.
        let words = "abcdefghi ".repeat(60);
        let cuts = pieces(&words);
        assert!(cuts.len() > 1, "{cuts:?}");
        for range in &cuts {
            let piece = &words[range.clone()];
            assert!(piece.chars().count() <= PIECE_CHARACTERS, "{range:?}");
            if range.end < words.len() {
                assert!(piece.ends_with(' '), "{range:?}");
            }
        }
        assert_eq!(cuts.last().map(|range| range.end), Some(words.len()));
        assert!(cuts.windows(2).all(|pair| pair[0].end == pair[1].start));
        // No white space: a cut comes before a letter, never before a combining mark or a
        // Devanagari vowel sign (a spacing mark of combining class 0), nor after a
        // zero-width joiner.
        let marks = "a\u{200D}ab\u{301}\u{93F}".repeat(200);
        let cuts = pieces(&marks);
        assert!(cuts.len() > 1, "{cuts:?}");
        for range in cuts.iter().skip(1) {
            let first = marks[range.clone()].chars().next();
            assert!(matches!(first, Some('a' | 'b')), "{range:?}");
            assert!(!marks[..range.start].ends_with('\u{200D}'), "{range:?}");
        }
        // Letters each after a zero-width joiner, as in a long emoji sequence: no cut.
        assert_eq!(pieces(&"a\u{200D}".repeat(300)).len(), 1);
        // A cut is never made inside a sequence with no place to cut: it comes after it.
        let attached = format!("a{}b", "\u{301}".repeat(400));
        assert_eq!(pieces(&attached).len(), 2);
        assert_eq!(&attached[pieces(&attached)[1].clone()], "b");
    }

    #[test]
    fn kerning_across_a_cut_is_kept() {
        // Issue #405: in a face that kerns `A` after a space, a long run of `A ` shaped in
        // pieces, which are cut between a space and an `A`, has every pair kerned as a
        // short run has: the words at each cut are shaped again together.
        let data = crate::testing::with_kerned_space(crate::testing::minimal(), -100);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        let request = ShapeRequest {
            features: Features {
                kerning: true,
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        let pair = shape(
            &face,
            "A A",
            &request,
            &mut Plans::default(),
            &mut Work::default(),
        );
        let kerned = ids(&pair)[1];
        let text = "A ".repeat(400) + "A";
        assert!(pieces(&text).len() > 2);
        let run = shape(
            &face,
            &text,
            &request,
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(run.nominal(), None);
        let spaces: Vec<(u16, i32)> = ids(&run)
            .into_iter()
            .filter(|(glyph, _, _)| *glyph == 1)
            .map(|(glyph, _, advance)| (glyph, advance))
            .collect();
        assert_eq!(spaces.len(), 400);
        assert!(
            spaces.iter().all(|&space| space == (kerned.0, kerned.2)),
            "{spaces:?}"
        );
    }

    /// The Mongolian letter A, which joins on both sides, in a script written left to right.
    const LETTER: char = '\u{1820}';

    /// A face in which [`LETTER`] takes its initial, medial and final forms (glyphs 1, 2
    /// and 3); the letter alone is glyph 4.
    fn joining_face() -> ShapingFace {
        let data = crate::testing::with_joining_letter(crate::testing::minimal(), 0x1820, b"mong");
        ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"))
    }

    /// The glyphs of a run of `letters` [`LETTER`]s shaped whole: the first initial, the
    /// last final and every other medial.
    fn joined(letters: usize) -> Vec<u16> {
        let mut glyphs = vec![2; letters];
        glyphs[0] = 1;
        glyphs[letters - 1] = 3;
        glyphs
    }

    #[test]
    fn letters_joined_across_the_cuts_of_a_long_run_keep_their_forms() {
        // Issue #405: a run of 600 letters that join, without a space, is cut between two
        // of them; each letter takes the form it takes in the run shaped whole, those at
        // the cuts included, as the characters around each piece and each cut shaped again
        // are its context. HarfRust marks the first glyph of each piece unsafe to put next
        // to another, so every cut is shaped again, from the start of the piece before it
        // to the end of the piece after it: the text before the second cut's pieces counts
        // here, the text after a piece only where a cut is not shaped again (next test).
        let face = joining_face();
        let request = ShapeRequest::default();
        let short = shape(
            &face,
            &LETTER.to_string().repeat(3),
            &request,
            &mut Plans::default(),
            &mut Work::default(),
        );
        let forms: Vec<u16> = ids(&short).iter().map(|glyph| glyph.0).collect();
        assert_eq!(forms, vec![1, 2, 3]);
        let alone = shape(
            &face,
            &LETTER.to_string(),
            &request,
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(ids(&alone)[0].0, 4);
        let text = LETTER.to_string().repeat(600);
        assert_eq!(pieces(&text).len(), 3);
        let run = shape(
            &face,
            &text,
            &request,
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(run.nominal(), None);
        let glyphs: Vec<u16> = ids(&run).iter().map(|glyph| glyph.0).collect();
        assert_eq!(glyphs, joined(600));
        let clusters: Vec<usize> = ids(&run).iter().map(|glyph| glyph.1).collect();
        assert_eq!(clusters, (0..600).map(|at| 3 * at).collect::<Vec<_>>());
    }

    #[test]
    fn letters_at_a_cut_not_shaped_again_take_their_forms_from_the_text_around_it() {
        // Issue #405: when shaping the words at the cuts again would take the layout past
        // its work, the pieces of a run stay as they were shaped, each with the characters
        // before and after it as its context: the letters on either side of each cut are
        // medial, as in the run shaped whole. The face's lookups count as one more than a
        // character's allowance, and the layout starts 600 short of its floor: its three
        // pieces fit, the first cut's 512 characters do not.
        let mut face = joining_face();
        face.lookups = WORK_PER_CHARACTER + 1;
        let text = LETTER.to_string().repeat(600);
        let mut work = Work {
            done: DOCUMENT_WORK_FLOOR - 600,
            ..Work::default()
        };
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let run = shape(
            &face,
            &text,
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut work,
        );
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get) - calls, 3);
        assert!(work.over, "{work:?}");
        assert_eq!(run.nominal(), None);
        let glyphs: Vec<u16> = ids(&run).iter().map(|glyph| glyph.0).collect();
        assert_eq!(glyphs, joined(600));
    }

    #[test]
    fn a_face_whose_piece_takes_more_work_than_its_length_allows_costs_one_piece() {
        // Issue #405: `A` makes three glyphs in a face of 16,383 lookups: the first piece
        // of a long run is shaped, passes its allowance, and the run is drawn nominally,
        // without HarfRust shaping its other pieces.
        let face = counted_face(3, 16_383);
        let text = "A".repeat(4 * PIECE_CHARACTERS);
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let run = shape(
            &face,
            &text,
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut Work::default(),
        );
        assert_eq!(run.nominal(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get) - calls, 1);
        assert_eq!(ids(&run).len(), text.len());
    }

    #[test]
    fn repeated_text_is_shaped_once() {
        let face = ShapingFace::new(minimal());
        let mut shaper = Shaper::new();
        let request = ShapeRequest::default();
        let first = shaper.shape(&face, "AA", &request);
        assert!(Arc::ptr_eq(&first, &shaper.shape(&face, "AA", &request)));
        // Other features, another face or other text are shaped anew.
        let kerned = ShapeRequest {
            features: Features {
                kerning: true,
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        assert!(!Arc::ptr_eq(&first, &shaper.shape(&face, "AA", &kerned)));
        let language = ShapeRequest {
            language: Some("ro".into()),
            ..ShapeRequest::default()
        };
        assert!(!Arc::ptr_eq(&first, &shaper.shape(&face, "AA", &language)));
        let other = ShapingFace::new(minimal());
        assert!(!Arc::ptr_eq(&first, &shaper.shape(&other, "AA", &request)));
    }

    #[test]
    fn the_cache_holds_at_most_its_capacity() {
        let face = ShapingFace::new(minimal());
        let request = ShapeRequest::default();
        let entry = |text: &str| {
            let key = CacheKey {
                face: face.id,
                request: request.clone(),
                text: text.to_owned(),
            };
            cost(
                &key,
                &shape(
                    &face,
                    text,
                    &request,
                    &mut Plans::default(),
                    &mut Work::default(),
                ),
            )
        };
        // Room for "AA" and "AAA" exactly.
        let mut shaper = Shaper::with_capacity(entry("AA") + entry("AAA"));
        let two = shaper.shape(&face, "AA", &request);
        let three = shaper.shape(&face, "AAA", &request);
        assert_eq!(shaper.cached_bytes, shaper.capacity);
        assert!(Arc::ptr_eq(&two, &shaper.shape(&face, "AA", &request)));
        assert!(Arc::ptr_eq(&three, &shaper.shape(&face, "AAA", &request)));
        // One more entry does not fit: the cache starts again with it.
        let one = shaper.shape(&face, "A", &request);
        assert_eq!(shaper.cached_bytes, entry("A"));
        assert!(Arc::ptr_eq(&one, &shaper.shape(&face, "A", &request)));
        assert!(!Arc::ptr_eq(&two, &shaper.shape(&face, "AA", &request)));
        // A run larger than the whole cache is not kept.
        let mut small = Shaper::with_capacity(entry("A"));
        let long = small.shape(&face, "AAAA", &request);
        assert_eq!(small.cached_bytes, 0);
        assert!(!Arc::ptr_eq(&long, &small.shape(&face, "AAAA", &request)));
    }

    #[test]
    fn an_entry_costs_its_glyphs_its_text_and_its_language() {
        let face = ShapingFace::new(minimal());
        let entry = |text: &str, language: Option<&str>| {
            let request = ShapeRequest {
                language: language.map(str::to_owned),
                ..ShapeRequest::default()
            };
            let key = CacheKey {
                face: face.id,
                request: request.clone(),
                text: text.to_owned(),
            };
            cost(
                &key,
                &shape(
                    &face,
                    text,
                    &request,
                    &mut Plans::default(),
                    &mut Work::default(),
                ),
            )
        };
        let glyph = std::mem::size_of::<ShapedGlyph>();
        // Two more characters: two more glyphs and two more bytes of text.
        assert_eq!(entry("AAAA", None) - entry("AA", None), 2 * glyph + 2);
        // A language adds its tag.
        assert_eq!(entry("AA", Some("ro")) - entry("AA", None), 2);
        // An empty run costs the entry itself: key, run, `Arc` and map slot.
        let fixed = std::mem::size_of::<CacheKey>()
            + std::mem::size_of::<ShapedRun>()
            + std::mem::size_of::<Arc<ShapedRun>>()
            + 2 * std::mem::size_of::<usize>();
        assert_eq!(entry("", None), fixed);
    }

    /// The features a request turns into, by tag.
    fn features(features: Features, script: Option<Script>) -> Vec<(String, u32)> {
        let mut list: Vec<(String, u32)> = features
            .opentype(script)
            .iter()
            .map(|feature| (feature.tag.to_string(), feature.value))
            .collect();
        list.sort();
        list
    }

    #[test]
    fn each_kind_of_ligature_is_its_own_opentype_feature() {
        let off = Features::default();
        let pairs = |kern, liga, clig, calt, hlig, dlig| {
            let mut list: Vec<(String, u32)> = [
                ("calt", calt),
                ("clig", clig),
                ("dlig", dlig),
                ("hlig", hlig),
                ("kern", kern),
                ("liga", liga),
            ]
            .iter()
            .map(|(tag, value)| ((*tag).to_owned(), *value))
            .collect();
            list.sort();
            list
        };
        assert_eq!(features(off, None), pairs(0, 0, 0, 0, 0, 0));
        let on = |change: fn(Ligatures) -> Ligatures| Features {
            ligatures: change(Ligatures::default()),
            ..off
        };
        assert_eq!(
            features(on(|l| l.with_standard(true)), None),
            pairs(0, 1, 0, 0, 0, 0)
        );
        assert_eq!(
            features(on(|l| l.with_contextual(true)), None),
            pairs(0, 0, 1, 0, 0, 0)
        );
        assert_eq!(
            features(on(|l| l.with_historical(true)), None),
            pairs(0, 0, 0, 0, 1, 0)
        );
        assert_eq!(
            features(on(|l| l.with_discretional(true)), None),
            pairs(0, 0, 0, 0, 0, 1)
        );
        let kerned = Features {
            kerning: true,
            ..off
        };
        assert_eq!(
            features(kerned, Some(Script::LATIN)),
            pairs(1, 0, 0, 0, 0, 0)
        );
        let alternates = Features {
            contextual_alternates: true,
            ..off
        };
        assert_eq!(
            features(alternates, Some(Script::CYRILLIC)),
            pairs(0, 0, 0, 1, 0, 0)
        );
    }

    #[test]
    fn scripts_beyond_the_standard_ones_keep_kerning_and_their_ligatures() {
        let features = features(Features::default(), Some(Script::ARABIC));
        assert_eq!(
            features,
            [("dlig".to_owned(), 0), ("hlig".to_owned(), 0)],
            "kerning, liga, clig and calt are left to the shaper"
        );
    }

    #[test]
    fn glyphs_beyond_the_face_become_the_missing_glyph() {
        let raw = |id, cluster| RawGlyph {
            id,
            cluster,
            x_advance: 10,
            x_offset: 1,
            y_offset: 2,
            unsafe_to_break: true,
        };
        let (glyphs, replaced) = place(
            [raw(4, 0), raw(5, 1), raw(70_000, 2), raw(1, 100)].into_iter(),
            5,
            10,
        );
        let ids: Vec<(u16, usize)> = glyphs
            .iter()
            .map(|glyph| (glyph.glyph.to_u16(), glyph.cluster))
            .collect();
        // 5 is beyond a face of five glyphs, 70000 beyond any; a cluster stays in the text.
        assert_eq!(ids, [(4, 0), (0, 1), (0, 2), (1, 10)]);
        assert_eq!(replaced, 2);
        assert!(glyphs.iter().all(|glyph| glyph.x_advance == 10
            && (glyph.x_offset, glyph.y_offset) == (1, 2)
            && glyph.unsafe_to_break));
    }

    #[test]
    fn standard_scripts_follow_the_run_and_others_keep_the_shapers_defaults() {
        let tags = |features: Vec<Feature>| -> Vec<String> {
            features
                .iter()
                .map(|feature| format!("{}={}", feature.tag, feature.value))
                .collect()
        };
        let off = Features::default();
        for script in [
            Script::LATIN,
            Script::ARMENIAN,
            Script::GEORGIAN,
            Script::RUNIC,
            Script::OGHAM,
        ] {
            let features = tags(off.opentype(Some(script)));
            assert!(
                features.contains(&"kern=0".to_owned()),
                "{script:?}: {features:?}"
            );
        }
        let features = tags(off.opentype(Some(Script::ARABIC)));
        assert!(
            !features.iter().any(|f| f.starts_with("kern")),
            "{features:?}"
        );
    }

    #[test]
    fn features_come_from_the_formatting() {
        let style = RunStyle::default()
            .with_kern_min(Some(Pt(10.0)))
            .with_ligatures(Ligatures::default().with_discretional(true))
            .with_contextual_alternates(true);
        let features = Features::of(&style, Pt(10.0));
        assert!(features.kerning && features.contextual_alternates);
        assert!(features.ligatures.discretional() && !features.ligatures.standard());
        assert!(!Features::of(&style, Pt(9.5)).kerning);
        assert_eq!(
            Features::of(&RunStyle::default(), Pt(72.0)),
            Features::default()
        );
    }

    #[test]
    fn a_face_whose_layout_tables_take_too_much_work_is_shaped_from_its_character_map() {
        // Issue #255: a GPOS whose one lookup refers 40,000 times to a subtable (offset 0,
        // the lookup itself), past the limit of references; and one of 4 references.
        let table = |references: u16| {
            let mut table: Vec<u8> = [1u16, 0, 10, 12, 14, 0, 0, 1, 4, 1, 0, references]
                .iter()
                .flat_map(|value| value.to_be_bytes())
                .collect();
            table.resize(table.len() + 2 * usize::from(references), 0);
            table
        };
        let font = |references| {
            let data = crate::testing::with_table(
                include_bytes!("../../officewright-font/tests/data/minimal.ttf").to_vec(),
                b"GPOS",
                &table(references),
            );
            ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"))
        };
        let shaped = |face: &ShapingFace| {
            shape(
                face,
                "A",
                &ShapeRequest::default(),
                &mut Plans::default(),
                &mut Work::default(),
            )
        };
        let damaged = shaped(&font(40_000));
        assert!(damaged.is_nominal());
        assert_eq!(ids(&damaged), [(2, 0, 600)]);
        assert!(!shaped(&font(4)).is_nominal());
    }
}
