//! Shaping: turning a run of text in one face into positioned glyphs, with HarfRust. No
//! HarfRust type leaves this module.
//!
//! A run is shaped in the face's design units, left to right; the layout scales the
//! result to the font size when it places it.

// reason: the layout itself shapes text once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module call the shaper.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::collections::HashMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use harfrust::{
    Buffer, BufferFlags, Direction, Feature, Language, Script, ShapeOptions, ShapePlan, ShaperFont,
    Tag,
};
use officewright_core::Pt;
use officewright_font::{FontFace, GlyphId};

use crate::ir::{Ligatures, RunStyle};
use crate::layout_tables::{Costs, Start};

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
    /// Whether one glyph can cause much more work in it than its lookups do visiting it once
    /// each ([`UNMETERED_PER_GLYPH`]), read from its tables when HarfRust first shapes it.
    heavy: Arc<OnceLock<bool>>,
    /// What each of its lookups can take, read when its work is first counted.
    costs: Arc<OnceLock<Costs>>,
    /// Whether HarfRust was given text in it, and so keeps what it has read of it.
    read: Arc<AtomicBool>,
}

impl ShapingFace {
    /// The face with its long runs shaped in pieces, as if it had more than
    /// [`WHOLE_RUN_LOOKUPS`] lookups.
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn in_pieces(self) -> Self {
        Self {
            lookups: self.lookups.max(WHOLE_RUN_LOOKUPS + 1),
            ..self
        }
    }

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
            heavy: Arc::default(),
            costs: Arc::default(),
            read: Arc::default(),
        }
    }

    /// What the face's lookups can take.
    fn costs(&self) -> &Costs {
        self.costs
            .get_or_init(|| crate::layout_tables::costs(self.face.data(), self.face.index()))
    }

    /// Whether the face's long runs are shaped in pieces, and HarfRust's work for each is
    /// counted as it goes ([`Meter`]): not for most fonts, as both take time.
    fn metered(&self) -> bool {
        let (data, index) = (self.face.data(), self.face.index());
        // Most fonts are below the limit by the bound that is quicker to read.
        let heavy = || {
            crate::layout_tables::most_per_glyph(data, index) > UNMETERED_PER_GLYPH
                && self.costs().per_glyph > UNMETERED_PER_GLYPH
        };
        self.lookups > WHOLE_RUN_LOOKUPS || *self.heavy.get_or_init(heavy)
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
/// without HarfRust, so that only one run of it takes that time in a layout (#405). That
/// time is bounded as HarfRust goes for a face that can take much ([`Meter`]).
const MAX_GLYPHS_PER_CHARACTER: usize = 32;

/// The most work the layout lets HarfRust do for each character of a run, the work
/// counted as the glyphs it shapes the run into times the lookups of the face's `GSUB`
/// and `GPOS` and the subtables of its AAT tables ([`Work`],
/// [`lookups`](crate::layout_tables::lookups)); a run that takes more is kept, but the
/// face's later runs are shaped nominally, and that is reported, so that a font whose
/// lookups each apply to glyphs it multiplies costs its time once (#405). This count is of
/// the glyphs HarfRust returns; what a font hides by joining its glyphs again before the
/// run ends, [`Meter`] counts, and the larger of both is the run's work.
///
/// Real text takes far less, measured with HarfRust 0.16.0 (2026-12-14) in every face of
/// 954 font files (`tests/fonts`, `tests/fonts-word`, a Linux installation): sample texts
/// of 37 scripts at most 1,043 a character (Noto Serif Tibetan, 1,214 lookups); the marks
/// of each of those scripts without a base, and each mark repeated 50 times, at most 3,666
/// (U+0F77 or U+0F79 in Noto Serif Tibetan); the committed corpus at most 64 a character
/// in a run and 53 in a document; the Word documents of `corpus-ext/` at most 64 in
/// either. This is 4.47 times the largest. HarfRust 0.16.0 gives up on Noto Sans Duployan
/// before this counts its work (#481).
///
/// What [`Meter`] counts takes less than this too, measured with HarfRust 0.16.0
/// (2026-12-28) in 962 such files and 30 fonts of Google Fonts whose glyphs depend most on
/// those around them: of 320 characters, sample texts of 15 scripts, the marks of 22 without
/// a base, each mark repeated, and every Unicode block a font has, in order and at random,
/// take at most 6,972 a character (the Urdu text in Gulzar), 2.3 times less, and in the
/// other fonts at most 2,705 (all the Arabic letters in Noto Nastaliq Urdu), but for Noto
/// Sans Duployan (#481). A shorter text takes at most 5,481 a character past
/// [`RUN_WORK_FLOOR`].
const WORK_PER_CHARACTER: u64 = 16_384;

/// The work any run may take however short it is, so that a short run in a face of many
/// lookups, whose glyphs a character are not yet averaged out, is not refused.
const RUN_WORK_FLOOR: u64 = 1 << 16;

/// The most work a layout may take on average for each character HarfRust has shaped, with
/// [`DOCUMENT_WORK_FLOOR`] on top: past it, every later run is shaped nominally, and that
/// is reported, so that many faces, or many runs that each take what a run may, cannot add
/// up. It is below what a run may take, for a font made to stay just under that: such work
/// can take 0.5 ms a character, 61 ns a visit, the text of the heaviest real font measured,
/// Gulzar, 0.02 ms ([`WORK_PER_CHARACTER`]).
const DOCUMENT_WORK_PER_CHARACTER: u64 = WORK_PER_CHARACTER / 2;

/// The work any layout may take besides, however short its text: as much as 8,192
/// characters may at the most a run may take for each, eight seconds in a font made for it.
const DOCUMENT_WORK_FLOOR: u64 = 1 << 27;

/// What it costs, in visits, that HarfRust reads a face, for each lookup of it: it keeps 16
/// bytes or more for each as long as the layout, while an entry of a lookup list takes two in
/// the file, so [`DOCUMENT_WORK_FLOOR`] bounds the memory many faces can take. The real face
/// with the most lookups, Harmattan's 1,778, takes a 2,300th of that.
const READING_WORK: u64 = 32;

/// The work a run or part of a run of `characters` characters may take.
fn run_allowance(characters: u64) -> u64 {
    characters
        .saturating_mul(WORK_PER_CHARACTER)
        .saturating_add(RUN_WORK_FLOOR)
}

/// The work a layout of `characters` characters may take.
fn document_allowance(characters: u64) -> u64 {
    characters
        .saturating_mul(DOCUMENT_WORK_PER_CHARACTER)
        .saturating_add(DOCUMENT_WORK_FLOOR)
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

    /// A shaper that has done the work any layout may take however short its text, so that a
    /// test takes it past its allowance with little text.
    #[cfg(test)]
    pub(crate) fn at_the_floor() -> Self {
        let mut shaper = Self::new();
        shaper.work.done = DOCUMENT_WORK_FLOOR;
        shaper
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
}

/// The characters of a piece of a long run ([`pieces`]). Each piece is counted against the
/// work it may take before the next is shaped, so that a face whose lookups each apply to
/// glyphs it multiplies costs one piece, not a run of 4,096 bytes (#405).
const PIECE_CHARACTERS: usize = 256;

/// The characters of the run on either side that a piece is shaped with, so that ligatures,
/// kerning, marks and joined letters at its ends come out as in the whole run; the glyphs
/// of only one of two neighbouring pieces are kept there ([`agreement`]).
const PIECE_MARGIN: usize = 32;

/// The most lookups of a face whose runs are shaped whole however long they are: HarfRust
/// keeps at most 256 glyphs a character of a long run, which so many lookups cannot take
/// past [`WORK_PER_CHARACTER`]. The fonts of `tests/fonts` have at most 64 lookups, Times
/// New Roman has 225.
const WHOLE_RUN_LOOKUPS: u64 = WORK_PER_CHARACTER / 256;

/// The most work one glyph may cause in such a face for its runs to be shaped whole and
/// their work not counted as it goes, as the face's tables bound it
/// ([`Costs::per_glyph`]): an eighth of what a run may take for each character, and a
/// quarter of what a layout may on average ([`DOCUMENT_WORK_PER_CHARACTER`]), so that no
/// text in it can come near either.
const UNMETERED_PER_GLYPH: u64 = WORK_PER_CHARACTER / 8;

/// How many glyphs for each of its characters a part of a run whose work is counted as it
/// goes ([`Meter`]) may hold when a lookup starts,
/// besides [`HELD_FLOOR`]: a lookup that multiplies them copies all of them for each, as
/// HarfRust shows the buffer to its [`Meter`], so that a part of many glyphs would cost
/// more in one lookup than all its lookups may. The most a real font holds past the floor
/// is 1.8 (Vietnamese in Noto Sans Math), in the measurement of [`WORK_PER_CHARACTER`].
const HELD_PER_CHARACTER: u64 = 8;

/// The glyphs any part may hold there however short it is: a character of a real font can
/// turn into a word, as U+FDFA does.
const HELD_FLOOR: u64 = 256;

/// What a message of HarfRust's costs, in visits of a glyph: it writes the text of each.
const MESSAGE_WORK: u64 = 16;

/// The lookup that HarfRust starts where it sends `message`, and whether a rule applies it.
fn lookup_of(message: &str) -> Option<(usize, bool)> {
    let rest = message.strip_prefix("start ")?;
    let (index, nested) = match rest.strip_prefix("recursing to lookup ") {
        Some(index) => (index, true),
        None => (rest.strip_prefix("lookup ")?, false),
    };
    Some((index.split(' ').next()?.parse().ok()?, nested))
}

/// The work HarfRust does for a part of a run, counted as it goes, which its result does not
/// show: a font can turn a character into many glyphs, have thousands of lookups visit each,
/// and join them into one again (#405), or have a lookup try thousands of rules at each that
/// do not match (#1034; [`Costs`]).
///
/// The count is an upper bound of what a font can have HarfRust do: a lookup counts with
/// every rule it has for each glyph of the buffer as if all of them went on to their last
/// glyph, a change its rules make counts as a glyph that it goes on to visit and that costs it
/// most, and what the count takes itself is part of it. So one allowance bounds them all
/// ([`run_allowance`]). The glyphs a rule passes over while it matches, such as marks a lookup
/// ignores, are not in it: HarfRust bounds those itself, by 4,096 for each character it is
/// given at once, and by 65,536 in all where they are fewer than 16.
///
/// HarfRust calls [`Meter::go_on`] with a message before each lookup, and before each other
/// step it can skip, and skips it when told so; the result is then given up. It also sends
/// messages about single glyphs, which it copies the buffer for while glyphs are substituted.
/// One lookup can do that hundreds of thousands of times with a buffer it filled itself, and
/// HarfRust goes on whatever it is told there, so the meter leaves it by unwinding
/// ([`GivenUp`]).
#[derive(Debug, Default)]
struct Meter {
    done: AtomicU64,
    /// The visits counted for the last step that visits all glyphs.
    started: AtomicU64,
    /// What a visit of the lookup of that step costs at most.
    most: AtomicU64,
    /// The glyphs the buffer held at the last message.
    held: AtomicU64,
    stopped: AtomicBool,
}

/// What a [`Meter`] unwinds HarfRust with, for [`give_up_when_told`] to catch: no panic, so
/// no panic hook runs. A program built to abort on a panic cannot unwind, and there HarfRust
/// ends the lookup it is in first.
struct GivenUp;

/// Runs `shape`, which a [`Meter`] may leave by unwinding; `None` when it did. A panic goes on
/// as if it was not caught.
///
/// What `shape` leaves half done is not used again: its buffer is given up with the run.
/// HarfRust shares nothing between runs but what it has read of the font, which it keeps only
/// once it is complete (`OnceLock`), and sends no message while it reads.
fn give_up_when_told<T>(shape: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(shape)) {
        Ok(shaped) => Some(shaped),
        Err(cause) if cause.is::<GivenUp>() => None,
        Err(cause) => resume_unwind(cause),
    }
}

/// Whether HarfRust sends `message` before a step that visits all glyphs of its buffer, and
/// skips the step when told so. The lookup of a rule applies at one glyph, and is not skipped.
fn is_step(message: &str) -> bool {
    message.starts_with("start ") && !message.contains(" recursing to lookup ")
}

impl Meter {
    /// Has HarfRust call a new meter while it shapes `buffer`, of `characters` characters, in
    /// `face` and in [`give_up_when_told`].
    fn watch(buffer: &mut Buffer, characters: u64, face: &ShapingFace) -> Arc<Self> {
        face.costs();
        let costs = Arc::clone(&face.costs);
        let meter = Arc::new(Self::default());
        let called = Arc::clone(&meter);
        buffer.set_message_function(Some(Box::new(move |buffer, _, message| {
            let held = u64::try_from(buffer.len()).unwrap_or(u64::MAX);
            // Glyphs have positions once none is substituted any more.
            let substituting = buffer.glyph_positions().is_empty();
            // What the lookup costs that the message says HarfRust starts, at every glyph or,
            // where a rule applies it, at one; every other step visits each glyph once.
            let start = || {
                let lookup = lookup_of(message).zip(costs.get());
                let Some(((index, nested), costs)) = lookup else {
                    return Start {
                        visits: held,
                        finding: 0,
                        most: 1,
                    };
                };
                if nested {
                    let most = costs.most(substituting, index);
                    return Start {
                        visits: most,
                        finding: 0,
                        most,
                    };
                }
                let glyphs = buffer.glyph_infos().iter().map(|info| info.glyph_id);
                costs.start(substituting, index, glyphs)
            };
            let goes_on = called.go_on(characters, held, substituting, message, start);
            if !goes_on && !is_step(message) && cfg!(panic = "unwind") {
                resume_unwind(Box::new(GivenUp));
            }
            goes_on
        })));
        meter
    }

    /// Counts what HarfRust does where it sends `message`, with `held` glyphs in the buffer
    /// of a part of `characters` characters and `start` telling the work of what it says
    /// HarfRust starts; returns whether it may go on.
    fn go_on(
        &self,
        characters: u64,
        held: u64,
        substituting: bool,
        message: &str,
        start: impl FnOnce() -> Start,
    ) -> bool {
        let step = is_step(message);
        let stopped = self.stopped.load(Ordering::Relaxed);
        // HarfRust still asks before each of the lookups it then skips.
        if stopped && step {
            return false;
        }
        let recursing = message.contains(" recursing to lookup ");
        let ends = message.starts_with("end ") && !recursing;
        let nested = recursing && message.starts_with("start ");
        let before = self.done.load(Ordering::Relaxed);
        let held_before = self.held.swap(held, Ordering::Relaxed);
        let done = if message.starts_with("skipped lookup ") {
            // Said after its start: the text has none of its glyphs, so it visits none. To
            // find out what it would take was work all the same.
            before.saturating_sub(self.started.load(Ordering::Relaxed))
        } else if step {
            let start = start();
            self.started.store(start.visits, Ordering::Relaxed);
            self.most.store(start.most, Ordering::Relaxed);
            before
                .saturating_add(start.visits)
                .saturating_add(start.finding)
        } else {
            let mut done = before;
            if nested {
                done = done.saturating_add(start().visits);
            }
            if substituting && !ends {
                // Said of single glyphs. The buffer is copied for it, which takes about an
                // eighth of a visit for each glyph.
                done = done.saturating_add(held / 8);
                // The lookup that runs may go on to a glyph that a rule of it changed, through
                // the rules of another lookup, and to each it added: those were not among the
                // glyphs it was counted for.
                let changed = u64::from(nested) + held.saturating_sub(held_before);
                let most = self.most.load(Ordering::Relaxed);
                done = done.saturating_add(changed.saturating_mul(most));
            }
            done
        }
        .saturating_add(MESSAGE_WORK);
        let most_held = characters
            .saturating_mul(HELD_PER_CHARACTER)
            .saturating_add(HELD_FLOOR);
        let stop = stopped || done > run_allowance(characters) || (step && held > most_held);
        // A step HarfRust is told to skip takes no work.
        if !(stop && step) {
            self.done.store(done, Ordering::Relaxed);
        }
        self.stopped.store(stop, Ordering::Relaxed);
        !stop
    }

    /// The work counted so far, and whether it was too much.
    fn read(&self) -> (u64, bool) {
        (
            self.done.load(Ordering::Relaxed),
            self.stopped.load(Ordering::Relaxed),
        )
    }
}

/// Shapes without the cache of runs: nominally for a face that is refused, and refusing a
/// face the run of which HarfRust shapes into more glyphs than the layout keeps, has one
/// cluster of more glyphs than that for its characters, or does not fit in HarfRust's
/// room.
///
/// A long run in a face of more than [`WHOLE_RUN_LOOKUPS`] lookups is shaped in pieces, and
/// nominally when its face is refused at one of them. The pieces are joined where both have
/// the same glyphs ([`agreement`]). Where they have none, as in a font whose glyphs depend on
/// text farther away than [`PIECE_MARGIN`], the clusters that lie across the cut are shaped
/// once more, by themselves, so that every character is drawn once and the run costs its
/// pieces, not the whole.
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
    // A code that is not a script would keep the script from being guessed from the text.
    let mut script = request
        .script
        .and_then(|code| Script::from_iso15924_tag(Tag::new(&code)))
        .filter(|script| *script != Script::UNKNOWN);
    let parts = if face.metered() {
        pieces(text)
    } else {
        vec![Part::whole(text)]
    };
    let long = parts.len() > 1;
    if long && script.is_none() {
        // The pieces take the script guessed from the whole run.
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        script = buffer.script();
    }
    // Shapes a part. A run shaped whole is kept when its face is refused for it, since
    // HarfRust has done the work; the other parts of a run are not to cost as much.
    let mut shape_part = |part: Part| {
        shape_part(face, font, text, part, (request, script), plans, work).and_then(|shaped| {
            match face.refused() {
                Some(why) if long => Err(why),
                _ => Ok(shaped),
            }
        })
    };
    let mut run = Shaped::default();
    // The text up to here is shaped for good: the glyphs of later joins are after it.
    let mut settled = 0;
    for part in parts {
        let Range { start: cut, .. } = part.kept;
        let end = part.shaped.end;
        let next = match shape_part(part) {
            Ok(next) => next,
            Err(why) => return shape_nominal(&face.face, text, why),
        };
        if cut == 0 {
            run = next;
            continue;
        }
        let (left, right) = agreement(&run, &next, text, cut)
            .map_or_else(|| across(&run, &next, cut, settled, end), |at| (at, at));
        run.keep_before(left);
        if left < right {
            let between = Part {
                shaped: left..right,
                kept: left..left,
            };
            match shape_part(between) {
                Ok(between) => run.append(between),
                Err(why) => return shape_nominal(&face.face, text, why),
            }
        }
        run.append(next.keep_from(right));
        settled = right;
    }
    let Shaped {
        mut glyphs,
        replaced,
    } = run;
    hyphen_minus_for_non_breaking_hyphens(&face.face, text, &mut glyphs);
    // The run may be kept as long as the layout; the spare room its pieces were gathered in
    // is given back.
    glyphs.shrink_to_fit();
    ShapedRun {
        glyphs,
        nominal: None,
        replaced: replaced.len(),
    }
}

/// A part of a run given to HarfRust at once, in bytes of the run's text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    /// The text HarfRust is given.
    shaped: Range<usize>,
    /// The text whose characters count for the work the layout may take: those of the piece
    /// without its margins, which count for the pieces beside it.
    kept: Range<usize>,
}

impl Part {
    fn whole(text: &str) -> Self {
        Self {
            shaped: 0..text.len(),
            kept: 0..text.len(),
        }
    }
}

/// The pieces of `text` for shaping: every [`PIECE_CHARACTERS`] characters with
/// [`PIECE_MARGIN`] more on either side, the last piece longer by at most a margin. A text
/// that one piece holds is one part.
fn pieces(text: &str) -> Vec<Part> {
    let mut starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let characters = starts.len();
    starts.push(text.len());
    // The byte where character `at` starts, or the end of the text.
    let byte = |at: usize| starts.get(at).copied().unwrap_or(text.len());
    let mut parts = Vec::new();
    let mut start = 0;
    while characters - start > PIECE_CHARACTERS + PIECE_MARGIN {
        let end = start + PIECE_CHARACTERS;
        parts.push(Part {
            shaped: byte(start.saturating_sub(PIECE_MARGIN))..byte(end + PIECE_MARGIN),
            kept: byte(start)..byte(end),
        });
        start = end;
    }
    parts.push(Part {
        shaped: byte(start.saturating_sub(PIECE_MARGIN))..text.len(),
        kept: byte(start)..text.len(),
    });
    parts
}

/// The glyphs HarfRust shaped a part of a run into, in the order of their clusters, which
/// are places in the run's text.
#[derive(Default)]
struct Shaped {
    glyphs: Vec<ShapedGlyph>,
    /// The cluster of each glyph that became the missing-glyph shape because the face does
    /// not have it.
    replaced: Vec<usize>,
}

impl Shaped {
    /// How many glyphs are of clusters before `place`.
    fn count_before(&self, place: usize) -> usize {
        self.glyphs.partition_point(|glyph| glyph.cluster < place)
    }

    /// The last cluster that starts before `place`.
    fn start_before(&self, place: usize) -> Option<usize> {
        let glyphs = self.glyphs.get(..self.count_before(place))?;
        glyphs.last().map(|glyph| glyph.cluster)
    }

    /// The first cluster that starts at `place` or after it.
    fn start_from(&self, place: usize) -> Option<usize> {
        let glyph = self.glyphs.get(self.count_before(place))?;
        Some(glyph.cluster)
    }

    /// Drops the clusters that start at `place` or after it.
    fn keep_before(&mut self, place: usize) {
        self.glyphs.truncate(self.count_before(place));
        self.replaced.retain(|&cluster| cluster < place);
    }

    /// Without the clusters that start before `place`.
    fn keep_from(mut self, place: usize) -> Self {
        self.glyphs.drain(..self.count_before(place));
        self.replaced.retain(|&cluster| cluster >= place);
        self
    }

    fn append(&mut self, mut next: Self) {
        self.glyphs.append(&mut next.glyphs);
        self.replaced.append(&mut next.replaced);
    }
}

/// Where `before`, shaped to a margin past the byte `cut` of `text`, and `after`, shaped
/// from a margin before it, can be joined: the cluster nearest to the cut that both start,
/// with the same glyphs in it and in the cluster before it. Only the half of the margins
/// next to the cut is looked at, so that both had the text around that place. `None` when
/// they agree nowhere there.
fn agreement(before: &Shaped, after: &Shaped, text: &str, cut: usize) -> Option<usize> {
    let (left, right) = text.split_at_checked(cut)?;
    let near = PIECE_MARGIN / 2;
    let from = left.char_indices().rev().take(near).last()?.0;
    let to = cut + right.chars().take(near).map(char::len_utf8).sum::<usize>();
    // Each cluster once, not once for each of its glyphs, of which a font can make very many.
    let clusters = after.glyphs.chunk_by(|a, b| a.cluster == b.cluster);
    clusters
        .filter_map(|glyphs| Some(glyphs.first()?.cluster))
        .filter(|place| (from..=to).contains(place))
        .filter(|&place| {
            let old = around(&before.glyphs, place);
            old.is_some() && old == around(&after.glyphs, place)
        })
        .min_by_key(|place| place.abs_diff(cut))
}

/// The text to shape by itself between `before` and `after`, which agree nowhere near
/// `cut`: the clusters of either that lie across the cut, but nothing before `settled`,
/// which is shaped for good. `after` ends at `end`.
fn across(
    before: &Shaped,
    after: &Shaped,
    cut: usize,
    settled: usize,
    end: usize,
) -> (usize, usize) {
    let left = before
        .start_before(cut)
        .map_or(settled, |at| at.max(settled));
    (left, after.start_from(cut.max(left)).unwrap_or(end))
}

/// The glyphs of the cluster of `glyphs` that starts at `place` and of the one before it;
/// `None` when either is not there.
fn around(glyphs: &[ShapedGlyph], place: usize) -> Option<&[ShapedGlyph]> {
    let start = glyphs.partition_point(|glyph| glyph.cluster < place);
    let end = glyphs.partition_point(|glyph| glyph.cluster <= place);
    let previous = glyphs.get(start.checked_sub(1)?)?.cluster;
    let from = glyphs.partition_point(|glyph| glyph.cluster < previous);
    (end > start).then(|| glyphs.get(from..end)).flatten()
}

/// Shapes `part` of `text`, counting HarfRust's work in `work`. `Err` says why the part,
/// and so its run, is shaped nominally.
fn shape_part(
    face: &ShapingFace,
    font: &harfrust::Font,
    text: &str,
    part: Part,
    (request, script): (&ShapeRequest, Option<Script>),
    plans: &mut Plans,
    work: &mut Work,
) -> Result<Shaped, Nominal> {
    if work.over {
        return Err(Nominal::DocumentWork);
    }
    let count = |range: &Range<usize>| {
        let part = text.get(range.clone()).unwrap_or_default();
        u64::try_from(part.chars().count()).unwrap_or(u64::MAX)
    };
    let (characters, kept) = (count(&part.shaped), count(&part.kept));
    let range = part.shaped;
    let part = text.get(range.clone()).unwrap_or_default();
    // Before HarfRust runs: every character makes a glyph at least, which each lookup may
    // visit, so a part that would take more than its allowance even so is not given to
    // HarfRust, nor one that would take the layout past its own.
    let least = characters.saturating_mul(face.lookups);
    if least > run_allowance(characters) {
        face.refuse(Nominal::FaceWork);
        return Err(Nominal::FaceWork);
    }
    if !face.read.swap(true, Ordering::Relaxed) {
        let read = face.lookups.saturating_mul(READING_WORK);
        work.done = work.done.saturating_add(read);
    }
    let layout = document_allowance(work.characters.saturating_add(kept));
    if work.done.saturating_add(least) > layout {
        work.over = true;
        return Err(Nominal::DocumentWork);
    }
    let mut buffer = Buffer::new();
    buffer.push_str(part);
    buffer.set_direction(Direction::LeftToRight);
    // The layout splits text into runs where the face, script or formatting changes, and
    // shapes each one with no context beyond it.
    let mut flags = BufferFlags::empty();
    if range.start == 0 {
        flags |= BufferFlags::BEGINNING_OF_TEXT;
    }
    if range.end >= text.len() {
        flags |= BufferFlags::END_OF_TEXT;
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
    let meter = face
        .metered()
        .then(|| Meter::watch(&mut buffer, characters, face));
    #[cfg(test)]
    HARFRUST_CALLS.with(|calls| calls.set(calls.get() + 1));
    let shaped = give_up_when_told(|| harfrust::shape(&shaper, &mut buffer, options));
    if shaped.is_some_and(|shaped| shaped.is_err()) {
        // HarfRust refuses a buffer only for reasons this code rules out (no direction,
        // a plan for another script); shaping nominally keeps the text all the same.
        return Err(Nominal::Tables);
    }
    // The work HarfRust did: each glyph it returns, which each lookup may have visited, or
    // what was counted as it went, where that is more; that alone when it was stopped, as
    // the lookups after that visited none.
    let (metered, stopped) = meter.map_or((0, false), |meter| meter.read());
    let done = if stopped {
        metered
    } else {
        u64::try_from(buffer.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(face.lookups)
            .max(metered)
    };
    work.done = work.done.saturating_add(done);
    work.characters = work.characters.saturating_add(kept);
    if work.done > document_allowance(work.characters) {
        work.over = true;
    }
    if stopped {
        // HarfRust left out the lookups after that, so the glyphs are not those of the text.
        face.refuse(Nominal::FaceWork);
        return Err(Nominal::FaceWork);
    }
    if !buffer.allocation_successful() {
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
    // One cluster past the bound: a run shaped whole is kept, as it is within the bound on
    // average, but HarfRust has done that work for it, so the face's later runs are shaped
    // without HarfRust.
    if crowded_cluster(buffer.glyph_infos(), part) {
        face.refuse(Nominal::Tables);
    }
    // A run shaped whole that passes its allowance is kept, as HarfRust has done its work,
    // but the face's later runs are shaped without HarfRust.
    if done > run_allowance(characters) {
        face.refuse(Nominal::FaceWork);
    }
    let raw = buffer
        .glyph_infos()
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
    let (mut glyphs, mut replaced) = place(raw, face.face.glyph_count(), part.len());
    for glyph in &mut glyphs {
        glyph.cluster += range.start;
    }
    for cluster in &mut replaced {
        *cluster += range.start;
    }
    Ok(Shaped { glyphs, replaced })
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
/// missing-glyph shape, whose cluster is in the second list, and a cluster stays within the
/// text.
fn place(
    raw: impl Iterator<Item = RawGlyph>,
    glyph_count: u16,
    text_len: usize,
) -> (Vec<ShapedGlyph>, Vec<usize>) {
    let mut replaced = Vec::new();
    let glyphs = raw
        .map(|raw| {
            let cluster = usize::try_from(raw.cluster)
                .unwrap_or(text_len)
                .min(text_len);
            let glyph = u16::try_from(raw.id)
                .ok()
                .filter(|id| *id < glyph_count)
                .map_or_else(
                    || {
                        replaced.push(cluster);
                        GlyphId::NOTDEF
                    },
                    GlyphId::new,
                );
            ShapedGlyph {
                glyph,
                cluster,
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

    /// The most a part of a run of 320 characters counts before it is given up.
    const MOST_OF_A_PIECE: u64 = 320 * WORK_PER_CHARACTER + RUN_WORK_FLOOR;

    /// The face of the test font with the lookups `lookups`.
    fn face_of(lookups: &[Vec<u8>], applied: &[u16]) -> ShapingFace {
        let data = crate::testing::with_lookups(crate::testing::minimal(), lookups, applied);
        ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"))
    }

    /// `text` in a face whose work passes what a part of a run may take: the run is drawn
    /// nominally after HarfRust shaped one part of it, which did no more than `most`, and
    /// the face's later runs without HarfRust.
    fn assert_given_up(face: &ShapingFace, text: &str, most: u64) {
        let request = ShapeRequest::default();
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let mut work = Work::default();
        let run = shape(face, text, &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), Some(Nominal::FaceWork));
        assert_eq!(run.glyphs().len(), text.chars().count());
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls + 1);
        assert!(work.done <= most, "{work:?}");
        let later = shape(face, "AA", &request, &mut Plans::default(), &mut work);
        assert_eq!(later.nominal(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls + 1);
    }

    #[test]
    fn a_run_whose_glyphs_every_lookup_takes_in_turn_is_given_up_midway() {
        // Issue #405: `A` turns into 240 glyphs, which 2,000 lookups then substitute in
        // turn: 480,000 substitutions for each `A`. HarfRust 0.16.0 does as many as its own
        // budget allows, 0.16.2 all of them, which takes 80 s for a run of 4,096 `A`s.
        let data =
            crate::testing::with_multiplied_a_and_swaps(crate::testing::minimal(), 240, 2_000);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        assert_given_up(&face, &"A".repeat(1_000), MOST_OF_A_PIECE);
    }

    #[test]
    fn glyphs_a_font_joins_again_count_as_the_work_they_took() {
        use crate::testing::{joins, multiplies, swaps};
        // Issue #405: `A` turns into glyphs that every lookup substitutes and the last joins
        // into one again, so that the run HarfRust returns has a glyph for each character;
        // in a face of many lookups, and in one of as few as are else not counted.
        let face = |copies: u16, times: usize| {
            let mut lookups = vec![multiplies(2, copies)];
            lookups.extend(vec![swaps(); times]);
            lookups.push(joins(copies));
            let applied: Vec<u16> = (0..u16::try_from(lookups.len()).expect("few")).collect();
            face_of(&lookups, &applied)
        };
        let run = Shaper::new().shape(&face(4, 10), "AA", &ShapeRequest::default());
        assert_eq!(run.nominal(), None);
        assert_eq!(ids(&run), [(2, 0, 600), (2, 1, 600)]);
        let many = face(8, 2_000);
        assert!(many.lookups > WHOLE_RUN_LOOKUPS);
        assert_given_up(&many, &"A".repeat(1_000), MOST_OF_A_PIECE);
        let few = face(60, 62);
        assert_eq!(few.lookups, WHOLE_RUN_LOOKUPS);
        assert_given_up(&few, &"A".repeat(1_000), MOST_OF_A_PIECE);
    }

    #[test]
    fn lookups_that_find_nothing_to_do_count_for_each_glyph() {
        use crate::testing::{joins, multiplies};
        // `A` turns into 8 glyphs, which the last lookup joins into one. The 2,200 between
        // look for two of glyph 4 (`Á`), and the text ends with its only one.
        let misses: Vec<u8> = [5_u16, 0, 1, 8, 3, 2, 0, 10, 10, 1, 1, 4]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let mut lookups = vec![multiplies(2, 8)];
        lookups.extend(vec![misses; 2_200]);
        lookups.push(joins(8));
        let applied: Vec<u16> = (0..2_202).collect();
        let face = face_of(&lookups, &applied);
        assert_given_up(&face, &format!("{}Á", "A".repeat(199)), MOST_OF_A_PIECE);
    }

    /// The start of a lookup that costs `visits`.
    fn start_of(visits: u64) -> Start {
        Start {
            visits,
            finding: 0,
            most: 1,
        }
    }

    /// What a meter counts after `messages`, each with how many glyphs are in the buffer,
    /// whose visits by what the messages say starts cost 5,000, took 300 to find out, and
    /// cost 70 at one glyph at most.
    fn counted(substituting: bool, messages: &[(&str, u64)]) -> u64 {
        let meter = Meter::default();
        let start = || Start {
            visits: 5_000,
            finding: 300,
            most: 70,
        };
        for (message, held) in messages {
            assert!(meter.go_on(1_000, *held, substituting, message, start));
        }
        meter.read().0
    }

    #[test]
    fn each_message_counts_as_the_work_it_tells_of() {
        let start = ("start lookup 3 feature 'ccmp'", 800);
        let started = 5_000 + 300 + 16;
        assert_eq!(counted(true, &[start]), started);
        let end = ("end lookup 3 feature 'ccmp'", 800);
        assert_eq!(counted(true, &[start, end]), started + 16);
        // What it took to find out that a skipped lookup would cost stays counted.
        let skipped = "skipped lookup 3 feature 'ccmp' because no glyph matches";
        assert_eq!(counted(true, &[start, (skipped, 800)]), 300 + 32);
        // The buffer is copied for a message about single glyphs until they have positions.
        // A lookup that a rule applies may change a glyph the one that runs goes on to.
        for (one, visits, changed) in [
            ("start recursing to lookup 4 at 7", 5_000, 70),
            ("end recursing to lookup 4", 0, 0),
            ("replacing glyph at 7 (single substitution)", 0, 0),
        ] {
            let counted = |substituting| counted(substituting, &[start, (one, 800)]) - started;
            assert_eq!(counted(true), visits + changed + 100 + 16, "{one}");
            assert_eq!(counted(false), visits + 16, "{one}");
        }
        // The lookup that runs may go on to each glyph added since the last message.
        let more = ("multiplied glyphs at 7,8,9", 808);
        let twice = [start, more, more];
        assert_eq!(counted(true, &twice), started + 8 * 70 + 2 * (101 + 16));
        // Those there when a lookup starts are in its visits.
        let next = ("start lookup 4 feature 'ccmp'", 900);
        assert_eq!(counted(true, &[start, next]), 2 * started);
    }

    #[test]
    fn a_step_that_would_pass_the_limit_is_not_counted_as_done() {
        let meter = Meter::default();
        let start = "start lookup 3 feature 'ccmp'";
        assert!(meter.go_on(1, 1, true, start, || start_of(WORK_PER_CHARACTER)));
        assert!(!meter.go_on(1, 1, true, start, || start_of(RUN_WORK_FLOOR)));
        assert_eq!(meter.read(), (WORK_PER_CHARACTER + 16, true));
        // HarfRust asks before every lookup after that too.
        assert!(!meter.go_on(1, 1, true, start, || start_of(0)));
    }

    #[test]
    fn a_message_names_the_lookup_that_starts() {
        assert_eq!(
            lookup_of("start lookup 37 feature 'ccmp'"),
            Some((37, false))
        );
        assert_eq!(
            lookup_of("start recursing to lookup 4 at 7"),
            Some((4, true))
        );
        for other in [
            "end lookup 37 feature 'ccmp'",
            "skipped lookup 37 feature 'ccmp' because no glyph matches",
            "end recursing to lookup 4",
            "start table kerx",
            "start lookup",
        ] {
            assert_eq!(lookup_of(other), None, "{other}");
        }
    }

    #[test]
    fn harfrust_sends_the_messages_the_meter_reads() {
        use crate::testing::{multiplies, swaps, swaps_again};
        // `A` becomes two glyphs, a rule swaps each, and the last lookup is for a glyph the
        // text does not have.
        let lookups = [
            multiplies(2, 2),
            swaps(),
            swaps_again(1, 1),
            multiplies(9, 2),
        ];
        let face = face_of(&lookups, &[0, 2, 3]);
        let shaper = ShaperFont::new(face.font.as_ref().expect("a font HarfRust reads"));
        let said = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut buffer = Buffer::new();
        buffer.push_str("A");
        buffer.guess_segment_properties();
        let heard = Arc::clone(&said);
        buffer.set_message_function(Some(Box::new(move |buffer, _, message| {
            let substituting = buffer.glyph_positions().is_empty();
            let mut heard = heard.lock().expect("one thread");
            heard.push((message.to_owned(), buffer.len(), substituting));
            true
        })));
        harfrust::shape(&shaper, &mut buffer, ShapeOptions::new()).expect("shaped");
        let said = said.lock().expect("one thread");
        let has = |start: &str, glyphs: usize, substituting: bool| {
            let found = |said: &(String, usize, bool)| {
                said.0.starts_with(start) && said.1 == glyphs && said.2 == substituting
            };
            assert!(said.iter().any(found), "{start}: {said:?}");
        };
        has("start lookup 0 feature 'ccmp'", 1, true);
        has("end lookup 0 feature 'ccmp'", 2, true);
        has("start lookup 2 feature 'ccmp'", 2, true);
        has("start recursing to lookup 1 at ", 2, true);
        has("end recursing to lookup 1", 2, true);
        has("replacing glyph at ", 2, true);
        has("start lookup 3 feature 'ccmp'", 2, true);
        has("skipped lookup 3 feature 'ccmp'", 2, true);
        has("end ", 2, false);
    }

    #[test]
    fn messages_about_positions_cost_no_copy_of_the_buffer() {
        // `A` is moved by a lookup of `GPOS`, 256 times.
        let moves: Vec<u8> = [1_u16, 0, 1, 8, 1, 8, 4, 10, 1, 1, 2]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let font = crate::testing::minimal();
        let data = crate::testing::with_layout(font, (b"GPOS", b"mark"), &[moves], &[0]);
        let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
        face.heavy.set(true).expect("not read yet");
        let mut work = Work::default();
        let request = ShapeRequest::default();
        let text = "A".repeat(256);
        let run = shape(&face, &text, &request, &mut Plans::default(), &mut work);
        assert_eq!(ids(&run).first(), Some(&(2, 0, 610)));
        assert!(work.done < 10_000, "{work:?}");
    }

    #[test]
    fn the_layout_counts_the_work_a_font_hides() {
        use crate::testing::{joins, multiplies};
        // The run comes back as one glyph, after 60 lookups looked at 40 in turn for a glyph 3
        // with glyph 4 after it.
        let misses = [5_u16, 0, 1, 8, 3, 2, 0, 10, 16, 1, 1, 3, 1, 1, 4];
        let mut lookups = vec![multiplies(2, 40)];
        lookups.extend(vec![
            misses.iter().flat_map(|v| v.to_be_bytes()).collect();
            60
        ]);
        lookups.push(joins(40));
        let applied: Vec<u16> = (0..62).collect();
        let face = face_of(&lookups, &applied);
        let mut work = Work::default();
        let request = ShapeRequest::default();
        let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
        assert_eq!((run.nominal(), run.glyphs().len()), (None, 1));
        assert!(work.done > 40 * 60, "{work:?}");
    }

    #[test]
    fn lookups_a_rule_applies_again_and_again_count() {
        use crate::testing::{multiplies, swaps, swaps_again};
        // Issue #405: one lookup whose rule applies another 4,000 times to a glyph, which
        // the face's three lookups do not show. HarfRust is stopped inside it.
        let lookups = [multiplies(2, 1), swaps(), swaps_again(1, 4_000)];
        let face = face_of(&lookups, &[0, 2]);
        assert_given_up(&face, &"A".repeat(1_000), MOST_OF_A_PIECE);
        // Four times are no more than in a real font.
        let lookups = [multiplies(2, 1), swaps(), swaps_again(1, 4)];
        let face = face_of(&lookups, &[0, 2]);
        assert!(!face.metered());
        let run = Shaper::new().shape(&face, "AA", &ShapeRequest::default());
        assert_eq!(
            ids(&run).iter().map(|glyph| glyph.0).collect::<Vec<_>>(),
            [3, 3]
        );
    }

    /// A lookup for each glyph of `glyphs`, in order, that tries `rules` rules at it, each of
    /// that glyph 20 times and one the text does not have after it.
    fn misses(glyphs: &[u16], rules: u16) -> Vec<Vec<u8>> {
        let lookup = |&glyph: &u16| {
            // One rule set after the coverage; the rules share one rule.
            let mut lookup = vec![5, 0, 1, 8, 1, 8, 1, 14, 1, 1, glyph, rules];
            lookup.extend(vec![2 + 2 * rules; usize::from(rules)]);
            lookup.extend([21, 0]);
            lookup.extend([glyph; 19]);
            lookup.push(9);
            lookup.iter().flat_map(|v| v.to_be_bytes()).collect()
        };
        glyphs.iter().map(lookup).collect()
    }

    #[test]
    fn rules_of_different_glyphs_do_not_add_up_to_a_watched_face() {
        // Three subtables of a lookup, 300 rules of 21 steps each, 787 visits: 2,362 in all,
        // past the limit, but each for a glyph of its own.
        let subtables: Vec<Vec<u8>> = misses(&[2, 3, 4], 300)
            .iter()
            .map(|lookup| lookup[8..].to_vec())
            .collect();
        let mut lookup: Vec<u8> = [5_u16, 0, 3].iter().flat_map(|v| v.to_be_bytes()).collect();
        for place in 0..3 {
            let offset = u16::try_from(12 + place * subtables[0].len()).expect("small");
            lookup.extend(offset.to_be_bytes());
        }
        lookup.extend(subtables.concat());
        assert!(!face_of(&[lookup], &[0]).metered());
        // One glyph with the rules of all three.
        assert!(face_of(&misses(&[2], 900), &[0]).metered());
    }

    #[test]
    fn rules_that_do_not_match_count_as_the_work_they_take() {
        // Issue #1034: a lookup that tries 8,000 rules of 21 steps at each `A`, 21,000 visits'
        // worth, is not given a part of a run. HarfRust's result, a glyph for each character
        // in a face of one lookup, does not show it.
        let face = face_of(&misses(&[2], 8_000), &[0]);
        assert!(face.metered());
        assert_given_up(&face, &"A".repeat(1_000), 1_000);
        // Several lookups of a fifth of that each add up.
        let face = face_of(&misses(&[2; 6], 1_600), &[0, 1, 2, 3, 4, 5]);
        assert_given_up(&face, &"A".repeat(320), MOST_OF_A_PIECE);
        // Where a rule applies it, 50 times to each `Á`, it counts as well.
        let mut lookups = misses(&[4], 4_000);
        lookups.push(crate::testing::swaps_again(0, 50));
        let face = face_of(&lookups, &[1]);
        assert_given_up(&face, &"Á".repeat(20), MOST_OF_A_PIECE);
    }

    #[test]
    fn rules_of_glyphs_the_text_does_not_have_cost_it_nothing() {
        // The rules are for `Á` (glyph 4) alone: a text of `A`s and one of a few `Á`s keep
        // the face, and one of nothing else gives it up.
        let request = ShapeRequest::default();
        let face = face_of(&misses(&[4], 8_000), &[0]);
        let few = format!("{}Á{}", "A".repeat(200), "A".repeat(119));
        for text in ["A".repeat(320), few] {
            let mut work = Work::default();
            let run = shape(&face, &text, &request, &mut Plans::default(), &mut work);
            assert_eq!(run.nominal(), None);
            assert!(work.done < 30_000, "{work:?}");
        }
        assert_given_up(&face, &"Á".repeat(320), 1_000);
    }

    #[test]
    fn a_glyph_that_a_rule_of_a_rule_changes_counts_for_the_lookup_that_goes_on_to_it() {
        // The text has `A` alone, for which the lookup has one rule. It applies a rule of
        // another lookup, which turns the `A` after it into `Á`, and the first lookup then
        // goes on to that, for which it has 8,000 rules.
        let be =
            |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
        let turns = be(&[1, 0, 1, 8, 1, 6, 2, 1, 1, 2]);
        // Two glyphs by their coverages, and the lookup applied to the second.
        let next = be(&[5, 0, 1, 8, 3, 2, 1, 14, 14, 1, 0, 1, 1, 2]);
        let first = [3_u16, 1, 1, 12, 0, 1, 1, 1, 2];
        let mut outer = be(&[5, 0, 2, 10, 10 + 2 * 9]);
        outer.extend(be(&first));
        outer.extend(&misses(&[4], 8_000)[0][8..]);
        let face = face_of(&[turns, next, outer], &[2]);
        assert_given_up(&face, &"A".repeat(320), MOST_OF_A_PIECE);
    }

    #[test]
    fn finding_out_what_skipped_lookups_would_take_counts() {
        // 40 lookups with 100 rules for `Á`, which the text does not have: HarfRust skips
        // them, but the 200 glyphs were looked up for each.
        let face = face_of(&misses(&[4; 40], 100), &(0..40).collect::<Vec<_>>());
        assert!(face.metered());
        let mut work = Work::default();
        let request = ShapeRequest::default();
        let text = "A".repeat(200);
        let run = shape(&face, &text, &request, &mut Plans::default(), &mut work);
        assert_eq!(run.nominal(), None);
        // More than the 8,000 visits that the glyphs and lookups count as at least.
        assert!((9_000..12_000).contains(&work.done), "{work:?}");
    }

    #[test]
    fn a_lookup_that_fills_the_buffer_and_copies_it_again_and_again_is_stopped_inside() {
        use crate::testing::{applies, multiplies, swaps};
        // Issue #405: one lookup turns every `A` into 240 glyphs and then swaps every `Á`
        // 5,000 times, for each of which HarfRust copies the 48,000 glyphs four times. It is
        // the only step that visits the buffer, so nothing before or after it can stop it.
        let filling = applies(&[(2, 0, 1), (4, 1, 5_000)]);
        let face = face_of(&[multiplies(2, 240), swaps(), filling], &[2]);
        let text = format!("{}{}", "A".repeat(200), "Á".repeat(56));
        assert_given_up(&face, &text, MOST_OF_A_PIECE);
    }

    #[test]
    fn a_panic_of_harfrust_is_not_taken_for_a_meter_that_gave_up() {
        assert_eq!(give_up_when_told(|| 7), Some(7));
        assert_eq!(
            give_up_when_told(|| -> u8 { resume_unwind(Box::new(GivenUp)) }),
            None
        );
        let other = catch_unwind(|| give_up_when_told(|| -> u8 { resume_unwind(Box::new(7)) }));
        assert_eq!(other.expect_err("unwound").downcast_ref(), Some(&7));
    }

    #[test]
    fn a_short_run_may_turn_into_a_word() {
        use crate::testing::{joins, multiplies, swaps};
        // One character becomes as many glyphs as any part may hold and 8 more, in a face
        // whose work is counted, and most are joined again: U+FDFA of an Arabic font becomes
        // a sentence. With two glyphs more it is given up.
        for (copies, nominal) in [(132, None), (133, Some(Nominal::FaceWork))] {
            let lookups = [
                multiplies(2, copies),
                multiplies(3, 2),
                swaps(),
                swaps(),
                joins(60),
            ];
            let face = face_of(&lookups, &[0, 1, 2, 3, 4]);
            assert!(face.metered());
            let run = Shaper::new().shape(&face, "A", &ShapeRequest::default());
            assert_eq!(run.nominal(), nominal, "{copies}");
        }
    }

    #[test]
    fn a_face_with_feature_variations_is_counted() {
        // Issue #405: a feature that only variations name can have the face's lookups again.
        let table = |variations: u16| -> Vec<u8> {
            [1, 1, 0, 0, 14, 0, variations, 0]
                .iter()
                .flat_map(|v: &u16| v.to_be_bytes())
                .collect()
        };
        for (variations, metered) in [(16, true), (0, false)] {
            for tag in [b"GSUB", b"GPOS"] {
                let font = crate::testing::minimal();
                let data = crate::testing::with_table(font, tag, &table(variations));
                let face = ShapingFace::new(FontFace::from_bytes(data, 0).expect("the test font"));
                assert_eq!(face.metered(), metered);
            }
        }
    }

    #[test]
    fn a_part_of_many_glyphs_is_given_up_before_the_next_lookup() {
        use crate::testing::{multiplies, swaps};
        // Issue #405: `A` turns into 15 glyphs and each of those into 20. HarfRust copies
        // the buffer for the message about each, so they are not multiplied a second time.
        let mut lookups = vec![multiplies(2, 15), multiplies(3, 20)];
        lookups.extend(vec![swaps(); 80]);
        let applied: Vec<u16> = (0..82).collect();
        let face = face_of(&lookups, &applied);
        assert_given_up(&face, &"A".repeat(320), 320 * 1_000);
    }

    #[test]
    fn a_short_run_in_a_face_of_many_lookups_is_shaped() {
        // The messages about lookups that have nothing to do count too, for a run of one
        // character as for a long one: as many as Noto Serif Tibetan has (1,214) take less
        // than any run may.
        let face = counted_face(1, 1_214);
        let run = Shaper::new().shape(&face, "A", &ShapeRequest::default());
        assert_eq!(run.nominal(), None);
        assert_eq!(face.refused(), None);
    }

    #[test]
    fn a_face_whose_run_takes_more_work_than_its_length_allows_is_shaped_nominally_after() {
        // Issue #405: `A` turns into 8 glyphs, which each of 2,400 lookups may visit.
        // HarfRust shapes the run to the end, but its 320 glyphs times 2,400 lookups pass
        // what 40 characters may take: the run is kept, as HarfRust has done the work, and
        // the face's later runs are shaped without HarfRust.
        let face = counted_face(8, 2_400);
        let request = ShapeRequest::default();
        let mut shaper = Shaper::new();
        let first = shaper.shape(&face, &"A".repeat(40), &request);
        assert_eq!(first.nominal(), None);
        assert_eq!(first.glyphs().len(), 320);
        let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
        let later = shaper.shape(&face, "AA", &request);
        assert_eq!(later.nominal(), Some(Nominal::FaceWork));
        assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get), calls);
        // The layout's own work is still within what it allows: another face is shaped.
        let other = ShapingFace::new(minimal());
        assert_eq!(shaper.shape(&other, "AA", &request).nominal(), None);
        // A run of a few characters in the same font takes no more than any run may.
        let fresh = counted_face(8, 2_400);
        let run = Shaper::new().shape(&fresh, "AAAAAAAA", &request);
        assert_eq!(run.nominal(), None);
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
            done: document_allowance(1),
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
            done: document_allowance(1) - 1,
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
        // Issue #405: runs that each take just under what a layout may for their characters
        // never take it past its allowance, however many there are, as a document of long
        // text in a face of many lookups does; not even with the work any layout may take
        // done before, but for what HarfRust reads of the face.
        let face = counted_face(1, DOCUMENT_WORK_PER_CHARACTER - 1);
        let text = "A".repeat(100);
        let request = ShapeRequest::default();
        let mut plans = Plans::default();
        let mut work = Work {
            done: DOCUMENT_WORK_FLOOR - 32 * face.lookups,
            ..Work::default()
        };
        for _ in 0..10 {
            let run = shape(&face, &text, &request, &mut plans, &mut work);
            assert_eq!(run.nominal(), None);
        }
        assert!(!work.over, "{work:?}");
        // Runs that take what a run may, more than that, do so only as long as the work any
        // layout may take lasts.
        let heavy = counted_face(1, WORK_PER_CHARACTER - 1);
        let run = shape(&heavy, &text, &request, &mut plans, &mut work);
        assert_eq!(run.nominal(), Some(Nominal::DocumentWork));
        let mut work = Work::default();
        let run = shape(&heavy, &text, &request, &mut plans, &mut work);
        assert_eq!((run.nominal(), work.over), (None, false));
        assert_eq!((face.refused(), heavy.refused()), (None, None));
    }

    #[test]
    fn what_harfrust_keeps_of_each_face_counts_once() {
        // It keeps something for each lookup, which takes two bytes in the file: a letter in
        // each of many faces would have it keep that of all.
        let request = ShapeRequest::default();
        let mut work = Work::default();
        let of_many_lookups = || {
            let mut face = counted_face(1, WHOLE_RUN_LOOKUPS + 1);
            face.lookups = 16_384;
            face
        };
        let face = of_many_lookups();
        for done in [33, 34] {
            let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
            assert_eq!(run.nominal(), None);
            assert_eq!(work.done, done * 16_384);
        }
        // Of faces like that, HarfRust is given 248.
        let mut work = Work {
            done: 247 * 33 * 16_384,
            ..Work::default()
        };
        for nominal in [None, Some(Nominal::DocumentWork)] {
            let face = of_many_lookups();
            let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
            let run = shape(&face, "A", &request, &mut Plans::default(), &mut work);
            assert_eq!(run.nominal(), nominal);
            let given = HARFRUST_CALLS.with(std::cell::Cell::get) - calls;
            assert_eq!(given, usize::from(nominal.is_none()));
        }
    }

    #[test]
    fn a_run_that_takes_exactly_its_allowance_keeps_its_face() {
        // Issue #405: 64 `A`s in a face of as many lookups as make their work exactly
        // their allowance are shaped, before and after HarfRust runs; one more `A` passes
        // it before HarfRust runs.
        let lookups = WORK_PER_CHARACTER + RUN_WORK_FLOOR / 64;
        let mut face = counted_face(1, WHOLE_RUN_LOOKUPS + 1);
        face.lookups = lookups;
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
        assert_eq!(work.done, run_allowance(64) + 32 * lookups);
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
    fn a_long_run_is_parted_every_256_characters_with_a_margin_on_either_side() {
        // Issue #405. A run that a piece and one margin hold is one part.
        let short = "é".repeat(PIECE_CHARACTERS + PIECE_MARGIN);
        assert_eq!(pieces(&short), [Part::whole(&short)]);
        // In bytes, two for each `é`.
        let part = |shaped, kept| Part { shaped, kept };
        assert_eq!(
            pieces(&"é".repeat(600)),
            [
                part(0..2 * 288, 0..2 * 256),
                part(2 * 224..2 * 544, 2 * 256..2 * 512),
                part(2 * 480..2 * 600, 2 * 512..2 * 600),
            ]
        );
        assert_eq!(pieces(&"é".repeat(289)).len(), 2);
    }

    /// `text` shaped whole, and in pieces as in a face of more lookups than
    /// [`WHOLE_RUN_LOOKUPS`], with how many times HarfRust was called for the pieces.
    fn whole_and_in_pieces(
        font: Vec<u8>,
        text: &str,
        request: &ShapeRequest,
    ) -> (ShapedRun, ShapedRun, usize) {
        let face = ShapingFace::new(FontFace::from_bytes(font, 0).expect("the test font"));
        assert!(face.lookups <= WHOLE_RUN_LOOKUPS);
        let shaped = |face: &ShapingFace| {
            let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
            let mut work = Work::default();
            let run = shape(face, text, request, &mut Plans::default(), &mut work);
            assert_eq!(run.nominal(), None);
            // Each character counts once for the layout's allowance, though the margins are
            // shaped twice, and the run holds no more room than its glyphs take.
            assert_eq!(
                work.characters,
                u64::try_from(text.chars().count()).expect("few")
            );
            assert_eq!(run.glyphs.capacity(), run.glyphs.len());
            (run, HARFRUST_CALLS.with(std::cell::Cell::get) - calls)
        };
        let (whole, calls) = shaped(&face);
        assert_eq!(calls, 1);
        let (parted, calls) = shaped(&face.in_pieces());
        (whole, parted, calls)
    }

    #[test]
    fn a_run_in_pieces_comes_out_as_the_run_shaped_whole() {
        let minimal = crate::testing::minimal;
        let kerning = ShapeRequest {
            features: Features {
                kerning: true,
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        let ligatures = ShapeRequest {
            features: Features {
                ligatures: Ligatures::default().with_standard(true),
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        // Ligatures of `A` and `Á`, one of them across every cut; a pair of a space and an
        // `A` that is kerned, on either side of the cuts; letters that join; and a
        // non-breaking hyphen drawn with the font's hyphen-minus.
        let ligature = || crate::testing::with_ligature(minimal(), 3);
        let kerned = || crate::testing::with_kerned_space(minimal(), -100);
        let joining = || crate::testing::with_joining_letter(minimal(), 0x1820, b"mong");
        for shift in 0..3 {
            for (font, unit, request) in [
                (ligature(), "AÁ", &ligatures),
                (kerned(), " A", &kerning),
                (kerned(), "A  A", &kerning),
                (joining(), "\u{1820}", &ShapeRequest::default()),
                (
                    joining(),
                    "\u{1820}\u{1820}\u{1820} ",
                    &ShapeRequest::default(),
                ),
                (
                    crate::testing::with_hyphen(minimal()),
                    "A\u{2011}",
                    &ShapeRequest::default(),
                ),
            ] {
                let text = "A".repeat(shift) + &unit.repeat(900 / unit.chars().count());
                let (whole, parted, calls) = whole_and_in_pieces(font, &text, request);
                assert_eq!(parted.glyphs(), whole.glyphs(), "{shift} {unit:?}");
                assert_eq!(calls, pieces(&text).len(), "{shift} {unit:?}");
            }
        }
    }

    #[test]
    fn the_pieces_of_a_run_take_the_script_of_the_whole() {
        // Kerning is off, but a script beyond the standard ones keeps it: the run is
        // Mongolian by its first letter, which only its first piece holds.
        let font = crate::testing::with_kerned_space(crate::testing::minimal(), -100);
        let text = "\u{1820}".to_owned() + &" A".repeat(400);
        let (whole, parted, _) = whole_and_in_pieces(font, &text, &ShapeRequest::default());
        assert_eq!(whole.glyphs()[1].x_advance, 150);
        assert_eq!(parted.glyphs(), whole.glyphs());
    }

    #[test]
    fn where_pieces_do_not_agree_every_character_is_still_drawn_once() {
        // Ligatures of two `A`s: which are joined depends on how many come before, so a
        // piece that starts at an odd one pairs them otherwise than the run does. The `A`
        // between the pairs of two such pieces is shaped by itself.
        let font = crate::testing::with_ligature_of_two(crate::testing::minimal(), 3);
        let request = ShapeRequest {
            features: Features {
                ligatures: Ligatures::default().with_standard(true),
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        // The pieces start at 0, 224, 480 and 736; the space puts the pairs of the first
        // at odd places, and the others pair from even ones.
        let text = format!(" {}", "A".repeat(999));
        let (whole, parted, calls) = whole_and_in_pieces(font, &text, &request);
        assert_eq!(whole.glyphs().len(), 1 + 500);
        assert_eq!(calls, 4 + 1);
        let clusters: Vec<(u16, usize)> = parted
            .glyphs()
            .iter()
            .map(|glyph| (glyph.glyph.to_u16(), glyph.cluster))
            .collect();
        let pairs = |range: Range<usize>| range.step_by(2).map(|at| (3, at));
        let mut expected = vec![(1, 0)];
        expected.extend(pairs(1..255));
        expected.push((2, 255));
        expected.extend(pairs(256..1000));
        assert_eq!(clusters, expected);
    }

    #[test]
    fn a_cluster_longer_than_the_pieces_is_drawn_once_and_costs_its_length() {
        // An `A` with 699 marks is one cluster, which no two pieces both start: the first
        // cut shapes both pieces beside it as one part, and the next only what is left.
        // The font has a dotted circle (glyph 4), which HarfRust draws before a mark that
        // starts a text; none of the pieces does.
        let drawn = |run: &ShapedRun| -> Vec<(u16, i32)> {
            let glyphs = run.glyphs().iter();
            glyphs.map(|g| (g.glyph.to_u16(), g.x_advance)).collect()
        };
        let font = || crate::testing::with_dotted_circle(crate::testing::minimal());
        let marks = "\u{301}".repeat(699);
        let text = format!("A{marks}");
        let (whole, parted, calls) = whole_and_in_pieces(font(), &text, &ShapeRequest::default());
        assert_eq!(whole.glyphs().len(), 700);
        assert_eq!(drawn(&parted), drawn(&whole));
        assert_eq!(calls, 3 + 2);
        let mut clusters: Vec<usize> = parted.glyphs().iter().map(|g| g.cluster).collect();
        clusters.dedup();
        // In bytes, two for each mark: 544 characters are the first piece with the second.
        assert_eq!(clusters, [0, 1 + 2 * 543]);
        // The text itself starts with a mark.
        let (whole, parted, _) = whole_and_in_pieces(font(), &marks, &ShapeRequest::default());
        assert_eq!(whole.glyphs()[0].glyph.to_u16(), 4);
        assert_eq!(drawn(&parted), drawn(&whole));
    }

    /// A glyph for each cluster of `clusters`: glyph 2 for those of `other`, else 1.
    fn glyphs_at(clusters: impl IntoIterator<Item = usize>, other: &[usize]) -> Shaped {
        let glyphs = clusters.into_iter().map(|cluster| ShapedGlyph {
            glyph: GlyphId::new(if other.contains(&cluster) { 2 } else { 1 }),
            cluster,
            x_advance: 0,
            x_offset: 0,
            y_offset: 0,
            unsafe_to_break: false,
        });
        Shaped {
            glyphs: glyphs.collect(),
            replaced: Vec::new(),
        }
    }

    #[test]
    fn what_is_shaped_between_two_pieces_begins_and_ends_at_clusters_of_theirs() {
        // The first piece ends in a cluster from 250 on, and the second has one up to 262.
        let before = glyphs_at((0..=250).chain(270..288), &[]);
        let after = glyphs_at([224].into_iter().chain(262..544), &[]);
        assert_eq!(across(&before, &after, 256, 0, 544), (250, 262));
        // All of the second piece is one cluster.
        assert_eq!(
            across(&before, &glyphs_at([224], &[]), 256, 0, 544),
            (250, 544)
        );
        // One cluster has been drawn from 250 up to 544, past the next cut, where the next
        // piece has a cluster for each character: those before 544 are not drawn again.
        let before = glyphs_at(0..=250, &[]);
        let after = glyphs_at(480..800, &[]);
        assert_eq!(across(&before, &after, 512, 544, 800), (544, 544));
    }

    #[test]
    fn pieces_are_joined_at_the_nearest_cluster_they_agree_on() {
        // `before` holds the text up to 288, `after` from 224.
        let shaped = |range: Range<usize>, other: &[usize]| glyphs_at(range, other);
        let text = " ".repeat(600);
        let after = shaped(224..544, &[]);
        let join = |other: &[usize]| agreement(&shaped(0..288, other), &after, &text, 256);
        assert_eq!(join(&[]), Some(256));
        // A cluster that differs is neither at the place nor before it.
        assert_eq!(join(&[256]), Some(255));
        assert_eq!(join(&[255, 256]), Some(254));
        assert_eq!(join(&[254, 255]), Some(257));
        // Only half of the margin is looked at: beyond it, the pieces' ends are near.
        let all = |from: usize, to: usize| (from..=to).collect::<Vec<_>>();
        assert_eq!(join(&all(240, 270)), Some(272));
        assert_eq!(join(&all(241, 271)), Some(240));
        assert_eq!(join(&all(240, 271)), None);
    }

    #[test]
    fn a_cluster_of_many_glyphs_beside_a_cut_is_compared_once() {
        // Two clusters of 20,000 glyphs, which both pieces have. Comparing them once for
        // each glyph of the second takes 800 million comparisons, once for the cluster
        // 40,000 (#405).
        let clusters = || [vec![255; 20_000], vec![256; 20_000]].concat();
        let (before, after) = (glyphs_at(clusters(), &[]), glyphs_at(clusters(), &[]));
        let text = " ".repeat(600);
        let start = std::time::Instant::now();
        assert_eq!(agreement(&before, &after, &text, 256), Some(256));
        let time = start.elapsed();
        assert!(time < std::time::Duration::from_secs(1), "{time:?}");
    }

    #[test]
    fn a_missing_glyph_beside_a_cut_is_counted_once() {
        // The ligature names a glyph the face does not have; one of them is across the
        // first cut, and others are in the margins on both sides of it.
        let font = crate::testing::with_ligature(crate::testing::minimal(), 999);
        let request = ShapeRequest {
            features: Features {
                ligatures: Ligatures::default().with_standard(true),
                ..Features::default()
            },
            ..ShapeRequest::default()
        };
        let text = format!("{}{}{}", " ".repeat(235), "AÁ".repeat(21), " ".repeat(400));
        let (whole, parted, calls) = whole_and_in_pieces(font, &text, &request);
        assert_eq!(whole.replaced_glyphs(), 21);
        assert_eq!(parted.replaced_glyphs(), 21);
        assert_eq!(parted.glyphs(), whole.glyphs());
        assert_eq!(calls, pieces(&text).len());
    }

    #[test]
    fn the_margins_of_pieces_do_not_count_as_characters() {
        // The document's allowance grows with its characters, each counted once.
        let face = counted_face(1, WHOLE_RUN_LOOKUPS + 1);
        let mut work = Work::default();
        let text = " ".repeat(1000);
        shape(
            &face,
            &text,
            &ShapeRequest::default(),
            &mut Plans::default(),
            &mut work,
        );
        assert_eq!(work.characters, 1000);
        // Besides, what HarfRust reads of the face counts, once.
        assert_eq!(work.done, (32 + 1000 + 6 * 32) * face.lookups);
    }

    #[test]
    fn a_face_whose_piece_takes_more_work_than_its_length_allows_costs_one_piece() {
        // Issue #405: `A` makes three glyphs in a face of 16,383 lookups: the first piece
        // of a long run is shaped, passes its allowance, and the run is drawn nominally,
        // without HarfRust shaping its other pieces.
        let shaped = |text: &str| {
            let face = counted_face(3, 16_383);
            let calls = HARFRUST_CALLS.with(std::cell::Cell::get);
            let run = shape(
                &face,
                text,
                &ShapeRequest::default(),
                &mut Plans::default(),
                &mut Work::default(),
            );
            assert_eq!(run.nominal(), Some(Nominal::FaceWork));
            assert_eq!(ids(&run).len(), text.len());
            HARFRUST_CALLS.with(std::cell::Cell::get) - calls
        };
        assert_eq!(shaped(&"A".repeat(4 * PIECE_CHARACTERS)), 1);
        // The same where only the last piece passes it.
        assert_eq!(shaped(&(" ".repeat(600) + &"A".repeat(40))), 3);
    }

    #[test]
    fn a_face_of_few_lookups_shapes_long_runs_whole() {
        for (lookups, calls) in [(WHOLE_RUN_LOOKUPS, 1), (WHOLE_RUN_LOOKUPS + 1, 4)] {
            let face = counted_face(1, lookups);
            let before = HARFRUST_CALLS.with(std::cell::Cell::get);
            shape(
                &face,
                &" ".repeat(1000),
                &ShapeRequest::default(),
                &mut Plans::default(),
                &mut Work::default(),
            );
            assert_eq!(HARFRUST_CALLS.with(std::cell::Cell::get) - before, calls);
        }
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
        assert_eq!(replaced, [1, 2]);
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
