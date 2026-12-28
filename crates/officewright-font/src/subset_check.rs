//! Whether a glyph of a face can go into a subset, checked one glyph at a time without
//! subsetting the face for each.
//!
//! The subsetter (subset 0.2.6) reads most of a face whatever glyphs it keeps, and only a
//! few things for each glyph. A face is subset once with `.notdef` alone, which settles
//! the first part; each glyph then needs only what the subsetter reads for it, read here
//! the way it reads it: its `glyf` entry and those of its components, or its `CFF `
//! charstring and Font DICT; its `hmtx` entry; and its glyph name index in a `post` table
//! of version 2.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use crate::error::{Cause, Error, Result};
use crate::font::{BoundingBox, FontFace, GlyphId};
use crate::subset::{SubsetBudget, subsetter_table_range};

/// The most components of composite glyphs that the checks of one face follow in all,
/// counted again for each glyph whose check reaches them. Each glyph found sound is not
/// followed again, so real fonts, whose composites have a few components and nest a few
/// levels deep, follow a few for each glyph checked; the limit bounds a crafted face
/// whose glyphs reach many components each.
const MAX_COMPONENTS: u32 = 1 << 22;

/// What the checks of a face's glyphs found so far, shared by the clones of the face.
#[derive(Default)]
pub(crate) struct SubsetCheck(Mutex<Option<State>>);

struct State {
    /// The tables the checks of each glyph read, if subsetting the face with `.notdef`
    /// alone succeeds, else its error.
    face: std::result::Result<Tables, Error>,
    /// The glyphs found sound, with all the glyphs their components use: a bit each.
    sound: Vec<u64>,
    /// The glyphs found damaged, with their errors.
    damaged: HashMap<u16, Error>,
    /// How many operands, operators and hint mask bytes decompiling the CFF glyphs still
    /// to check may read: one subset may read no more for all its glyphs.
    steps: u32,
    /// How many operands, operators and hint mask bytes the checks of CFF glyphs may
    /// still read in all, those of glyphs that fail included.
    work: u32,
    /// How many more components of composite glyphs the checks may follow.
    components: u32,
    /// The glyphs found sound whose components may reach a glyph past the face's glyph
    /// count, a bit each: only glyphs whose closure, or `.notdef`'s, reaches one can
    /// take every glyph ID with `.notdef`.
    past: Vec<u64>,
    /// Whether `.notdef`'s components reach a glyph past the face's glyph count.
    notdef_past: bool,
    /// The boxes of the CFF glyphs asked for so far, `None` for those without one: a text asks
    /// for the box of a letter each time it has it, and following an outline takes as long as
    /// checking the glyph does.
    boxes: HashMap<u16, Option<BoundingBox>>,
    /// How many operands, operators and hint mask bytes finding the boxes of CFF glyphs may
    /// still read in all, apart from `work`, so that no box takes a glyph out of a subset.
    box_work: u32,
}

/// Where the tables are that the subsetter reads for each glyph it keeps, found as it
/// finds them.
struct Tables {
    /// The `glyf` table and its `loca`, if the subsetter takes the TrueType outlines;
    /// else it takes the `CFF ` table.
    glyf: Option<Glyf>,
    /// The `hmtx` table, if the subsetter finds one.
    hmtx: Option<Hmtx>,
    /// The number of glyph name indexes of a `post` table of version 2.
    post: Option<u16>,
    /// Where the `CFF ` table is, and what the checks of its glyphs need of it, if the
    /// subsetter takes the CFF outlines.
    cff: Option<(Range<usize>, crate::cff::CffGlyphs)>,
    /// Whether the subsetter's glyph closure may read more than [`MAX_CLOSURE_COST`]
    /// for a glyph and `.notdef` ([`Glyf::may_read_long`]).
    heavy: bool,
}

struct Glyf {
    loca: Range<usize>,
    glyf: Range<usize>,
    /// Whether `loca` has 32-bit offsets.
    long: bool,
}

struct Hmtx {
    hmtx: Range<usize>,
    /// `numberOfHMetrics` as the subsetter reads it from `hhea`.
    metrics: u16,
}

impl SubsetCheck {
    /// Checks `glyph` of `face`, which this check belongs to; see
    /// [`FontFace::check_subset_glyph`].
    pub(crate) fn check(&self, face: &FontFace, glyph: GlyphId) -> Result<()> {
        let glyph_count = face.glyph_count();
        if glyph.to_u16() >= glyph_count {
            return Err(Error::GlyphOutOfRange {
                face: face.index(),
                glyph,
                glyph_count,
            });
        }
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let state = state.get_or_insert_with(|| State::new(face, MAX_COMPONENTS));
        state.check(face, glyph.to_u16())
    }

    /// The box of `glyph` of `face`, which this check belongs to; see
    /// [`FontFace::glyph_bounding_box`]. It is that of the outlines the subsetter takes.
    pub(crate) fn bounding_box(&self, face: &FontFace, glyph: GlyphId) -> Option<BoundingBox> {
        if glyph.to_u16() >= face.glyph_count() {
            return None;
        }
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let state = state.get_or_insert_with(|| State::new(face, MAX_COMPONENTS));
        let tables = state.face.as_mut().ok()?;
        if let Some((range, glyphs)) = &mut tables.cff {
            let cff = face.data().get(range.clone()).unwrap_or_default();
            let (glyph, em) = (glyph.to_u16(), face.units_per_em());
            let work = &mut state.box_work;
            let find = || crate::cff::glyph_box(cff, glyphs, glyph, em, work);
            return *state.boxes.entry(glyph).or_insert_with(find);
        }
        let entry = tables.glyf.as_ref()?.entry(face.data(), glyph.to_u16())?;
        if entry.is_empty() {
            return Some(BoundingBox::default());
        }
        // After the number of contours.
        let edge = |n: usize| i16_at(entry, 2 + 2 * n);
        let moved = tables.moved(face.data(), glyph.to_u16())?;
        let across = |n: usize| i16::try_from(i32::from(edge(n)?) + moved).ok();
        Some(BoundingBox::new([
            across(0)?,
            edge(1)?,
            across(2)?,
            edge(3)?,
        ]))
    }
}

impl State {
    /// Subsets `face` with `.notdef` alone, and finds the tables the glyphs' checks read;
    /// the checks may follow `components` components of composite glyphs.
    fn new(face: &FontFace, components: u32) -> Self {
        let mut budget = SubsetBudget::new(u64::MAX);
        let tables = face
            .subset_within(std::iter::empty(), &mut budget)
            .and_then(|_| Tables::read(face));
        // What decompiling `.notdef` read, of what one subset may read.
        let read = u64::MAX - budget.left();
        let steps = u64::from(crate::cff::MAX_STEPS).saturating_sub(read);
        let mut components = components;
        let notdef_past = match &tables {
            Ok(Tables {
                glyf: Some(glyf), ..
            }) => reaches_past(glyf, face.data(), face.glyph_count(), &mut components),
            _ => false,
        };
        let cff = tables.as_ref().ok().and_then(|tables| tables.cff.as_ref());
        let box_work = cff.map_or(0, |(range, _)| crate::cff::box_work(range.len()));
        Self {
            face: tables,
            sound: vec![0; 1024],
            damaged: HashMap::new(),
            steps: u32::try_from(steps).unwrap_or(0),
            work: crate::cff::MAX_CHECK_WORK,
            components,
            past: vec![0; 1024],
            notdef_past,
            boxes: HashMap::new(),
            box_work,
        }
    }

    fn check(&mut self, face: &FontFace, glyph: u16) -> Result<()> {
        let Self {
            face: tables,
            sound,
            damaged,
            steps,
            work,
            components,
            past,
            notdef_past,
            ..
        } = self;
        let tables = match tables {
            Ok(tables) => tables,
            Err(err) => return Err(err.duplicate()),
        };
        if glyph == 0 || is_marked(sound, glyph) {
            return Ok(());
        }
        if let Some(err) = damaged.get(&glyph) {
            return Err(err.duplicate());
        }
        let index = face.index();
        let data = face.data();
        let checked = if let Some(glyf) = &tables.glyf {
            let checked = check_closure(
                &ClosureCheck {
                    tables,
                    glyf,
                    data,
                    glyph_count: face.glyph_count(),
                    heavy: tables.heavy,
                },
                glyph,
                &mut Found {
                    sound,
                    past,
                    damaged,
                    components,
                    notdef_past: *notdef_past,
                },
            );
            // A damaged component is kept too, so that the glyphs that use it fail
            // without reading it again.
            if let Err(Failure::Glyph(component, reason)) = &checked {
                if *component != glyph {
                    let failure = Failure::Glyph(*component, reason.clone());
                    damaged.insert(*component, failure.error(index, *component));
                }
            }
            checked.map_err(|failure| failure.error(index, glyph))
        } else if let Some((range, glyphs)) = &mut tables.cff {
            let cff = data.get(range.clone()).unwrap_or_default();
            // The glyph takes what it read off the steps only once it passed everything.
            crate::cff::check_glyph(cff, glyphs, index, glyph, *steps, work).and_then(|read| {
                tables
                    .metrics(data, glyph)
                    .map_err(|reason| Failure::Glyph(glyph, reason).error(index, glyph))?;
                *steps = steps.saturating_sub(read);
                Ok(())
            })
        } else {
            Err(Error::Subset {
                face: index,
                source: Cause::new("the tables the subsetter reads for each glyph cannot be read"),
            })
        };
        match &checked {
            Ok(()) => mark(sound, glyph),
            Err(err) => {
                damaged.insert(glyph, err.duplicate());
            }
        }
        checked
    }
}

fn is_marked(bits: &[u64], glyph: u16) -> bool {
    bits.get(usize::from(glyph / 64))
        .is_some_and(|word| word & 1 << (glyph % 64) != 0)
}

fn mark(bits: &mut [u64], glyph: u16) {
    if let Some(word) = bits.get_mut(usize::from(glyph / 64)) {
        *word |= 1 << (glyph % 64);
    }
}

/// Why a TrueType glyph cannot go into a subset.
enum Failure {
    /// The glyph and the glyphs its components use take every glyph ID with `.notdef`.
    AllIds,
    /// The subsetter's glyph closure of the glyph and `.notdef` costs this, more than
    /// [`MAX_CLOSURE_COST`].
    TooLong(u64),
    /// Glyph `.0`, the glyph checked or one of the components it uses, is damaged.
    Glyph(u16, String),
    /// Glyph `.0` was found damaged before.
    Known(u16),
    /// Following the components went past [`MAX_COMPONENTS`].
    Limit,
}

impl Failure {
    /// The error for `glyph` of face `face`.
    fn error(self, face: u32, glyph: u16) -> Error {
        let damaged = |text: String| Error::Subset {
            face,
            source: Cause::new(text),
        };
        match self {
            Self::Glyph(at, reason) if at == glyph => damaged(format!("glyph {glyph}: {reason}")),
            Self::Glyph(at, reason) => damaged(format!(
                "glyph {glyph} uses glyph {at} as a component, and glyph {at}: {reason}"
            )),
            Self::Known(at) => damaged(format!(
                "glyph {glyph} uses glyph {at} as a component, which cannot go into a subset"
            )),
            Self::AllIds => Error::SubsetUnsupported {
                face,
                source: Cause::new(format!(
                    "glyph {glyph} and the glyphs its components use take all 65536 glyph \
                     IDs with .notdef, more than the subsetter can number"
                )),
            },
            Self::TooLong(cost) => Error::TableOverLimit {
                face,
                table: "glyf",
                source: Cause::new(format!(
                    "the subsetter's glyph closure of glyph {glyph} may read the glyphs and \
                     their components {cost} times, more than {MAX_CLOSURE_COST}"
                )),
            },
            Self::Limit => Error::TableOverLimit {
                face,
                table: "glyf",
                source: Cause::new(format!(
                    "checking glyph {glyph} follows more than the {MAX_COMPONENTS} components \
                     of composite glyphs the checks of one face may follow"
                )),
            },
        }
    }
}

/// Fails where subsetting the TrueType outlines of `face` to `kept`, in the order the
/// subsetter numbers them (`.notdef` first, then each glyph once), would make the
/// subsetter's glyph closure number all 65,536 glyph IDs, on which it panics
/// ([`number_closure`]), or cost more than [`MAX_CLOSURE_COST`] ([`closure_cost`]); Ok for
/// a face whose `glyf` table it does not take.
pub(crate) fn check_subset_closure(face: &FontFace, kept: &[u16]) -> Result<()> {
    let data = face.data();
    let Ok(font) = crate::font::font_ref(data, face.index()) else {
        return Ok(());
    };
    let table = |tag: &[u8; 4]| subsetter_table_range(&font, data, tag);
    let (Some(glyf), Some(loca), Some(head)) = (table(b"glyf"), table(b"loca"), table(b"head"))
    else {
        return Ok(());
    };
    let Some(long) = data.get(head).and_then(|head| i16_at(head, 50)) else {
        return Ok(());
    };
    let glyf = Glyf {
        loca,
        glyf,
        long: long != 0,
    };
    let face = face.index();
    if let Some(Numbering::AllIds) = number_closure(&glyf, data, kept, None) {
        return Err(Error::SubsetUnsupported {
            face,
            source: Cause::new(
                "the glyphs to keep and the glyphs their components use take all 65536 glyph \
                 IDs with .notdef, more than the subsetter can number",
            ),
        });
    }
    match closure_cost(&glyf, data, kept, None) {
        Some(cost) if cost > MAX_CLOSURE_COST => Err(Error::TableOverLimit {
            face,
            table: "glyf",
            source: Cause::new(format!(
                "the subsetter's glyph closure of the glyphs to keep may read the glyphs and \
                 their components {cost} times, more than {MAX_CLOSURE_COST}"
            )),
        }),
        _ => Ok(()),
    }
}

/// What [`check_closure`] reads a face's glyphs from.
struct ClosureCheck<'a> {
    tables: &'a Tables,
    glyf: &'a Glyf,
    data: &'a [u8],
    glyph_count: u16,
    /// Whether the subsetter's closure of a glyph with `.notdef` may read more than
    /// [`MAX_CLOSURE_COST`] in this face ([`Glyf::may_read_long`]).
    heavy: bool,
}

/// What the checks of a face's TrueType glyphs found so far.
struct Found<'a> {
    sound: &'a mut [u64],
    past: &'a mut [u64],
    damaged: &'a HashMap<u16, Error>,
    components: &'a mut u32,
    notdef_past: bool,
}

/// Checks `glyph` and every glyph its components use, as the subsetter's glyph closure
/// and its `glyf`, `hmtx` and `post` code read them, taking the glyphs marked in `sound`
/// and those in `damaged` as found. Where the check succeeds, it marks every glyph it
/// reached as sound: the glyphs their components use were all reached too.
///
/// Components may name glyphs past the face's glyph count, which the subsetter keeps
/// where `loca` gives them an entry. Where the glyph's components, or `.notdef`'s, reach
/// one, the glyphs they use might take every glyph ID with `.notdef`, on which the
/// subsetter panics, so that is checked as it numbers them ([`number_closure`]),
/// within the components the checks may follow.
fn check_closure(
    face: &ClosureCheck<'_>,
    glyph: u16,
    found: &mut Found<'_>,
) -> std::result::Result<(), Failure> {
    let mut reached = vec![glyph];
    let mut seen = HashSet::from([glyph]);
    let mut reaches_past = false;
    let mut at = 0;
    while let Some(&next) = reached.get(at) {
        at += 1;
        if is_marked(found.sound, next) {
            reaches_past |= is_marked(found.past, next);
            continue;
        }
        if next != glyph && found.damaged.contains_key(&next) {
            return Err(Failure::Known(next));
        }
        let components = face
            .glyf
            .components(face.data, next)
            .and_then(|components| face.tables.metrics(face.data, next).map(|()| components))
            .map_err(|reason| Failure::Glyph(next, reason))?;
        for component in components {
            *found.components = found.components.checked_sub(1).ok_or(Failure::Limit)?;
            reaches_past |= component >= face.glyph_count;
            if seen.insert(component) {
                reached.push(component);
            }
        }
    }
    if reaches_past || found.notdef_past {
        let components = Some(&mut *found.components);
        match number_closure(face.glyf, face.data, &[0, glyph], components) {
            Some(Numbering::AllIds) => return Err(Failure::AllIds),
            Some(Numbering::Ends) => {}
            None => return Err(Failure::Limit),
        }
    }
    if face.heavy {
        let components = Some(&mut *found.components);
        match closure_cost(face.glyf, face.data, &[0, glyph], components) {
            Some(cost) if cost > MAX_CLOSURE_COST => return Err(Failure::TooLong(cost)),
            Some(_) => {}
            None => return Err(Failure::Limit),
        }
    }
    for glyph in reached {
        mark(found.sound, glyph);
        if reaches_past {
            mark(found.past, glyph);
        }
    }
    Ok(())
}

/// Whether the components of `.notdef`, followed as far as they go, reach a glyph past
/// `glyph_count`; each component read takes one off `components`, and none are left
/// counts as reaching one.
fn reaches_past(glyf: &Glyf, data: &[u8], glyph_count: u16, components: &mut u32) -> bool {
    let mut seen = vec![0u64; 1024];
    mark(&mut seen, 0);
    let mut stack = vec![0];
    while let Some(glyph) = stack.pop() {
        for component in glyf.components(data, glyph).unwrap_or_default() {
            let Some(left) = components.checked_sub(1) else {
                return true;
            };
            *components = left;
            if component >= glyph_count {
                return true;
            }
            if !is_marked(&seen, component) {
                mark(&mut seen, component);
                stack.push(component);
            }
        }
    }
    false
}

/// The most that the subsetter's glyph closure of one subset may cost, as
/// [`closure_cost`] bounds it. The subsetter reads a glyph and its components again each
/// time it reaches the glyph (<https://github.com/typst/subsetter/issues/36>), which
/// costs a composite that names one glyph many times, which names many in turn, their
/// product; at this bound it takes about 0.05 to 0.1 s. A subset of every glyph of a real
/// font costs well under a tenth of it.
pub(crate) const MAX_CLOSURE_COST: u64 = 1 << 24;

/// How the subsetter's glyph closure of a set of glyphs ends, as [`number_closure`] finds.
#[derive(Debug, PartialEq, Eq)]
enum Numbering {
    /// It ends, numbering every glyph it reaches, or stops with an error of its own.
    Ends,
    /// It numbers all 65,536 glyph IDs, and panics.
    AllIds,
}

/// A bound on what the subsetter's glyph closure of `kept` reads: the sum, over the
/// glyphs that `kept` and the components it uses reach, as the subsetter's
/// `component_glyphs` reads components, of (1 + the times the composites among them name
/// the glyph) × (1 + the glyph's components). The subsetter reaches a glyph at most once
/// for each time a composite it read names it, and once more if it is kept, and reads its
/// components each time, so it reads no more than this; and the bound grows with the
/// glyphs kept, whatever order the subsetter takes them in, so that a glyph whose subset
/// it refuses refuses every subset that keeps it, and one it takes, every subset of its
/// own glyphs. Each component read takes one off `components`, if given; `None` where a
/// composite has more than are left, which uses them up, and with none left a composite
/// is not read at all.
fn closure_cost(
    glyf: &Glyf,
    data: &[u8],
    kept: &[u16],
    mut components: Option<&mut u32>,
) -> Option<u64> {
    let mut named: HashMap<u16, u64> = HashMap::new();
    let mut own: HashMap<u16, u64> = HashMap::new();
    let mut stack: Vec<u16> = Vec::new();
    for &glyph in kept {
        if own.insert(glyph, 0).is_none() {
            stack.push(glyph);
        }
    }
    while let Some(glyph) = stack.pop() {
        let entry = glyf
            .entry(data, glyph)
            .filter(|entry| i16_at(entry, 0).is_some_and(|contours| contours < 0));
        // None left: the composite is not read at all, so that the next checks do not
        // read it again either.
        if entry.is_some() && components.as_deref() == Some(&0) {
            return None;
        }
        let found = entry.and_then(closure_components).unwrap_or_default();
        if let Some(components) = components.as_deref_mut() {
            let len = u32::try_from(found.len()).unwrap_or(u32::MAX);
            let Some(left) = components.checked_sub(len) else {
                *components = 0;
                return None;
            };
            *components = left;
        }
        own.insert(glyph, found.len() as u64);
        for component in found {
            *named.entry(component).or_insert(0) += 1;
            if let std::collections::hash_map::Entry::Vacant(entry) = own.entry(component) {
                entry.insert(0);
                stack.push(component);
            }
        }
    }
    Some(own.iter().fold(0u64, |cost, (glyph, &components)| {
        let named = named.get(glyph).copied().unwrap_or(0);
        cost.saturating_add((1 + named).saturating_mul(1 + components))
    }))
}

/// How the subsetter forms the glyph closure of `kept` (`glyf::closure` in its
/// `src/glyf.rs`): it takes the glyphs to keep, and each glyph's components as it reaches
/// the glyph, reading them as its `component_glyphs` does, which stops at the first it
/// cannot read; it stops at a glyph whose entry is too short for a header, with an error
/// of its own; it panics ("remapper was overflowed") once it numbers all 65,536 glyph
/// IDs; and it reads a glyph again each time it reaches the glyph, which it does once for
/// each time the glyph was put aside to read before it was numbered.
///
/// A glyph reached again has had every component it has numbered by then, so reading it
/// again numbers nothing and fails nowhere, and here it is not read again. Each component
/// read the first time takes one off `components`, if given; `None` where none are left.
fn number_closure(
    glyf: &Glyf,
    data: &[u8],
    kept: &[u16],
    mut components: Option<&mut u32>,
) -> Option<Numbering> {
    let mut numbered = vec![0u64; 1024];
    let mut read = vec![0u64; 1024];
    let mut count = 0usize;
    let mut stack: Vec<u16> = kept.to_vec();
    let take = |components: &mut Option<&mut u32>, len: u32| -> Option<()> {
        if let Some(components) = components.as_deref_mut() {
            let Some(left) = components.checked_sub(len) else {
                *components = 0;
                return None;
            };
            *components = left;
        }
        Some(())
    };
    for &glyph in kept {
        if !is_marked(&numbered, glyph) {
            mark(&mut numbered, glyph);
            count += 1;
        }
    }
    while let Some(glyph) = stack.pop() {
        if !is_marked(&numbered, glyph) {
            mark(&mut numbered, glyph);
            count += 1;
        }
        if count > usize::from(u16::MAX) {
            return Some(Numbering::AllIds);
        }
        if is_marked(&read, glyph) {
            continue;
        }
        mark(&mut read, glyph);
        let Some(entry) = glyf.entry(data, glyph) else {
            continue;
        };
        if entry.is_empty() {
            continue;
        }
        let Some(contours) = i16_at(entry, 0) else {
            return Some(Numbering::Ends);
        };
        if contours >= 0 {
            continue;
        }
        // None left: the composite is not read at all; more than are left: they are
        // all used, so that the next checks do not read it again.
        if components.as_deref() == Some(&0) {
            return None;
        }
        let Some(found) = closure_components(entry) else {
            return Some(Numbering::Ends);
        };
        take(
            &mut components,
            u32::try_from(found.len()).unwrap_or(u32::MAX),
        )?;
        stack.extend(found.into_iter().filter(|&c| !is_marked(&numbered, c)));
    }
    Some(Numbering::Ends)
}

impl Tables {
    /// Finds the tables of `face` as the subsetter finds them. Subsetting the face with
    /// `.notdef` alone has succeeded, so those it needs are there and readable.
    fn read(face: &FontFace) -> Result<Self> {
        let data = face.data();
        let font = crate::font::font_ref(data, face.index())?;
        let table = |tag: &[u8; 4]| subsetter_table_range(&font, data, tag);
        let unreadable = || Error::Subset {
            face: face.index(),
            source: Cause::new("the tables the subsetter reads for each glyph cannot be read"),
        };
        let glyf = match table(b"glyf") {
            Some(glyf) => {
                let loca = table(b"loca").ok_or_else(unreadable)?;
                let head = table(b"head")
                    .and_then(|head| data.get(head))
                    .ok_or_else(unreadable)?;
                // indexToLocFormat, at byte 50 of `head`.
                let long = i16_at(head, 50).ok_or_else(unreadable)? != 0;
                Some(Glyf { loca, glyf, long })
            }
            None => None,
        };
        let hmtx = match table(b"hmtx") {
            Some(hmtx) => {
                let metrics = table(b"hhea")
                    .and_then(|hhea| data.get(hhea))
                    .and_then(number_of_h_metrics)
                    .ok_or_else(unreadable)?;
                Some(Hmtx { hmtx, metrics })
            }
            None => None,
        };
        let post = match table(b"post").and_then(|post| data.get(post)) {
            Some(post) if u32_at(post, 0) == Some(0x0002_0000) => {
                // numGlyphs, after the 32 bytes of the header.
                Some(u16_at(post, 32).ok_or_else(unreadable)?)
            }
            _ => None,
        };
        // The subsetter reads `CFF ` only when it finds no `glyf` table.
        let cff = match glyf {
            Some(_) => None,
            None => crate::cff::CffGlyphs::read(&font, data),
        };
        let heavy = glyf.as_ref().is_some_and(|glyf| glyf.may_read_long(data));
        Ok(Self {
            glyf,
            hmtx,
            post,
            cff,
            heavy,
        })
    }

    /// Fails where the subsetter cannot read the `hmtx` entry or the `post` glyph name
    /// index of `glyph`, with the reason.
    fn metrics(&self, data: &[u8], glyph: u16) -> std::result::Result<(), String> {
        if let Some(hmtx) = &self.hmtx {
            if hmtx.side_bearing(data, glyph).is_none() {
                return Err("it has no entry in the hmtx table".to_owned());
            }
        }
        if let Some(count) = self.post {
            if glyph >= count {
                return Err(format!(
                    "the post table names {count} glyphs, so it has no name for this one"
                ));
            }
        }
        Ok(())
    }

    /// How far to the right of where its `glyf` entry has it the outline of `glyph` is drawn:
    /// so far that its left edge is at its left side bearing, or as far as that component goes
    /// whose metrics the glyph takes (`USE_MY_METRICS`; the last one that says so). `None`
    /// where an entry cannot be read, and past [`MAX_METRICS_COMPONENTS`].
    fn moved(&self, data: &[u8], mut glyph: u16) -> Option<i32> {
        const USE_MY_METRICS: u16 = 0x0200;
        let (glyf, hmtx) = (self.glyf.as_ref()?, self.hmtx.as_ref()?);
        let mut left = MAX_METRICS_COMPONENTS;
        loop {
            let entry = glyf.entry(data, glyph)?;
            let (contours, edge) = if entry.is_empty() {
                (0, 0)
            } else {
                (i16_at(entry, 0)?, i16_at(entry, 2)?)
            };
            let mut metrics = None;
            let mut next = (contours < 0).then_some(10);
            while let Some(at) = next {
                left = left.checked_sub(1)?;
                let component = Component::read(entry, at)?;
                if component.flags & USE_MY_METRICS != 0 {
                    metrics = Some(component.glyph);
                }
                next = component.next;
            }
            match metrics {
                Some(component) => glyph = component,
                None => return Some(i32::from(hmtx.side_bearing(data, glyph)?) - i32::from(edge)),
            }
        }
    }
}

/// The most components [`Tables::moved`] reads for a glyph. Real glyphs have a few; a damaged
/// one could name itself, or have as many as the file is long.
const MAX_METRICS_COMPONENTS: u32 = 1024;

impl Hmtx {
    /// The left side bearing of `glyph`, `None` where its entry is not in the table whole.
    fn side_bearing(&self, data: &[u8], glyph: u16) -> Option<i16> {
        let hmtx = data.get(self.hmtx.clone()).unwrap_or_default();
        let (glyph, metrics) = (usize::from(glyph), usize::from(self.metrics));
        // An advance width and a left side bearing for the first glyphs, then a left side
        // bearing alone.
        let at = if glyph < metrics {
            glyph * 4 + 2
        } else {
            metrics * 4 + (glyph - metrics) * 2
        };
        i16_at(hmtx, at)
    }
}

/// `numberOfHMetrics`, at byte 34 of `hhea`, as the subsetter reads it: it skips the 34
/// bytes before only where there are 34, and reads a shorter table from its start.
fn number_of_h_metrics(hhea: &[u8]) -> Option<u16> {
    let at = if hhea.len() >= 34 { 34 } else { 0 };
    u16_at(hhea, at)
}

impl Glyf {
    /// Whether a glyph closure with `.notdef` and one glyph more can cost more than
    /// [`MAX_CLOSURE_COST`] in this face ([`closure_cost`]): with `total` components in all
    /// the face's composites and `most` in one, it reaches at most `total` + 2 glyphs, which
    /// composites name `total` times in all, so it costs at most
    /// (2 × `total` + 2) × (`most` + 1). Real fonts stay far below.
    fn may_read_long(&self, data: &[u8]) -> bool {
        let entries = data
            .get(self.loca.clone())
            .map_or(0, |loca| loca.len() / if self.long { 4 } else { 2 });
        let (mut total, mut most) = (0u64, 0u64);
        for glyph in 0..entries.min(1 << 16) {
            let Some(entry) = u16::try_from(glyph)
                .ok()
                .and_then(|glyph| self.entry(data, glyph))
            else {
                continue;
            };
            if i16_at(entry, 0).is_some_and(|contours| contours < 0) {
                let found = closure_components(entry).map_or(0, |found| found.len() as u64);
                total += found;
                most = most.max(found);
            }
        }
        (2 * total + 2).saturating_mul(most + 1) > MAX_CLOSURE_COST
    }

    /// The `glyf` entry of `glyph`, as the subsetter's `Table::glyph_data` finds it from its
    /// `loca` entries; `None` where they give no range of the table.
    fn entry<'a>(&self, data: &'a [u8], glyph: u16) -> Option<&'a [u8]> {
        let loca = data.get(self.loca.clone()).unwrap_or_default();
        let glyf = data.get(self.glyf.clone()).unwrap_or_default();
        let offset = |n: usize| {
            if self.long {
                u32_at(loca, 4 * n).and_then(|offset| usize::try_from(offset).ok())
            } else {
                u16_at(loca, 2 * n).map(|offset| 2 * usize::from(offset))
            }
        };
        let (from, to) = offset(usize::from(glyph)).zip(offset(usize::from(glyph) + 1))?;
        glyf.get(from..to)
    }

    /// The components of `glyph` as the subsetter reads its `glyf` entry: none for an
    /// empty or simple glyph; fails where the entry cannot be read, with the reason.
    fn components(&self, data: &[u8], glyph: u16) -> std::result::Result<Vec<u16>, String> {
        let entry = self
            .entry(data, glyph)
            .ok_or_else(|| "its loca entries do not give a range of the glyf table".to_owned())?;
        if entry.is_empty() {
            return Ok(Vec::new());
        }
        let contours = i16_at(entry, 0)
            .ok_or_else(|| "its glyf entry is too short for a glyph header".to_owned())?;
        if contours >= 0 {
            return Ok(Vec::new());
        }
        composite_components(entry)
            .ok_or_else(|| "its composite glyph description is cut off".to_owned())
    }
}

#[cfg(test)]
thread_local! {
    /// How many components [`Component::read`] and [`closure_components`] have read
    /// on this thread, for the tests that bound the work of the checks.
    static COMPONENTS_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A component of a composite glyph description.
struct Component {
    flags: u16,
    glyph: u16,
    /// Where the next one starts in the entry, if there is one.
    next: Option<usize>,
}

impl Component {
    /// The component at byte `at` of `entry`, read as the subsetter's `remap_component_glyph`
    /// (`src/glyf.rs`) reads it, `None` where it fails.
    fn read(entry: &[u8], mut at: usize) -> Option<Self> {
        const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
        const WE_HAVE_A_SCALE: u16 = 0x0008;
        const MORE_COMPONENTS: u16 = 0x0020;
        const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
        const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
        let flags = u16_at(entry, at)?;
        let glyph = u16_at(entry, at + 2)?;
        #[cfg(test)]
        COMPONENTS_READ.with(|read| read.set(read.get() + 1));
        at += 4;
        at += if flags & ARG_1_AND_2_ARE_WORDS != 0 {
            4
        } else {
            2
        };
        at += if flags & WE_HAVE_A_SCALE != 0 {
            2
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            4
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            8
        } else {
            0
        };
        // The arguments and the scale are read whole.
        entry.get(..at)?;
        Some(Self {
            flags,
            glyph,
            next: (flags & MORE_COMPONENTS != 0).then_some(at),
        })
    }
}

/// The components of a composite glyph description, `None` where one cannot be read.
fn composite_components(entry: &[u8]) -> Option<Vec<u16>> {
    // After numberOfContours and the bounding box. The instructions after the last component
    // are copied as they are.
    let mut next = Some(10);
    let mut components = Vec::new();
    while let Some(at) = next {
        let component = Component::read(entry, at)?;
        components.push(component.glyph);
        next = component.next;
    }
    Some(components)
}

/// The components of a composite glyph description as the subsetter's closure reads them
/// (`component_glyphs` in its `src/glyf.rs`): `None` where the header is cut off, and
/// otherwise the components up to the first whose flags or glyph cannot be read.
fn closure_components(entry: &[u8]) -> Option<Vec<u16>> {
    const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
    const WE_HAVE_A_SCALE: u16 = 0x0008;
    const MORE_COMPONENTS: u16 = 0x0020;
    const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
    const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
    entry.get(..10)?;
    let mut at = 10;
    let mut components = Vec::new();
    // Each read that runs past the entry leaves the place unchanged, as the subsetter's
    // reader does; only the flags and the glyph end the components.
    let skip = |at: &mut usize, len: usize| {
        if entry.get(*at..*at + len).is_some() {
            *at += len;
        }
    };
    loop {
        let (Some(flags), Some(component)) = (u16_at(entry, at), u16_at(entry, at + 2)) else {
            return Some(components);
        };
        at += 4;
        components.push(component);
        #[cfg(test)]
        COMPONENTS_READ.with(|read| read.set(read.get() + 1));
        if flags & ARG_1_AND_2_ARE_WORDS != 0 {
            skip(&mut at, 2);
            skip(&mut at, 2);
        } else {
            skip(&mut at, 2);
        }
        if flags & WE_HAVE_A_SCALE != 0 {
            skip(&mut at, 2);
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            skip(&mut at, 2);
            skip(&mut at, 2);
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            for _ in 0..4 {
                skip(&mut at, 2);
            }
        }
        if flags & MORE_COMPONENTS == 0 {
            return Some(components);
        }
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_be_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestFont, glyph_entries, hhea, hmtx, post_naming, subset_checks};

    /// The test font with `entries` as its `glyf` entries, at the offsets their lengths
    /// give, unpadded.
    fn with_glyphs(entries: &[Vec<u8>]) -> TestFont {
        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        for entry in entries {
            loca.extend_from_slice(&u32::try_from(glyf.len()).unwrap().to_be_bytes());
            glyf.extend_from_slice(entry);
        }
        loca.extend_from_slice(&u32::try_from(glyf.len()).unwrap().to_be_bytes());
        TestFont::new("Check Sans")
            .with_table(b"glyf", glyf)
            .with_table(b"loca", loca)
    }

    /// The composite glyph 4, `Á`, with its second component `component` instead of the
    /// acute.
    fn aacute_with(component: u16) -> Vec<u8> {
        let mut entry = glyph_entries()[4].clone();
        let at = entry.len() - 6;
        entry[at..at + 2].copy_from_slice(&component.to_be_bytes());
        entry
    }

    #[test]
    fn passes_every_glyph_of_a_sound_face() {
        let checks = subset_checks(&TestFont::new("Check Sans").build());
        assert_eq!(checks, vec![Ok(()); 5]);
        let checks = subset_checks(&with_glyphs(&glyph_entries()).build());
        assert_eq!(checks, vec![Ok(()); 5]);
    }

    #[test]
    fn gives_the_box_of_each_glyph_as_its_entry_does() {
        let sound = [
            Some([50, 0, 450, 700]),
            // The space draws nothing.
            Some([0; 4]),
            Some([0, 0, 600, 700]),
            Some([100, 600, 250, 750]),
            Some([0, 0, 600, 850]),
            // Past the last glyph.
            None,
        ];
        assert_eq!(boxes(TestFont::new("Check Sans").build()), sound);
        let side_bearings = hmtx();
        let short = font_of(&even_entries(), true).with_table(b"hmtx", side_bearings);
        assert_eq!(boxes(short.build()), sound);
        // An entry that ends in the box.
        let mut entries = glyph_entries();
        entries[3].truncate(9);
        let cut = boxes(with_glyphs(&entries).build());
        assert_eq!((cut[2], cut[3]), (sound[2], None));
    }

    /// The boxes of the glyphs of the font `data`, and of the one past its last.
    fn boxes(data: Vec<u8>) -> Vec<Option<[i16; 4]>> {
        let face = FontFace::from_bytes(data, 0).unwrap();
        let glyphs = 0..=face.glyph_count();
        let boxes = glyphs.map(|glyph| face.glyph_bounding_box(GlyphId::new(glyph)));
        boxes
            .map(|found| found.map(|b| [b.x_min(), b.y_min(), b.x_max(), b.y_max()]))
            .collect()
    }

    /// An `hmtx` table of these left side bearings, the last `alone` of them without widths, and
    /// its `hhea`.
    fn bearings(all: [i16; 5], alone: usize) -> [(&'static [u8; 4], Vec<u8>); 2] {
        let metrics = all.len() - alone;
        let mut table = Vec::new();
        for (glyph, bearing) in all.iter().enumerate() {
            if glyph < metrics {
                table.extend_from_slice(&500u16.to_be_bytes());
            }
            table.extend_from_slice(&bearing.to_be_bytes());
        }
        let mut hhea = hhea();
        let at = hhea.len() - 2;
        hhea[at..].copy_from_slice(&u16::try_from(metrics).unwrap().to_be_bytes());
        [(b"hmtx", table), (b"hhea", hhea)]
    }

    #[test]
    fn gives_the_box_of_a_glyph_at_its_left_side_bearing() {
        let with = |entries: &[Vec<u8>], all, alone| {
            let [(hmtx, bearings), (hhea, metrics)] = bearings(all, alone);
            let font = with_glyphs(entries)
                .with_table(hmtx, bearings)
                .with_table(hhea, metrics);
            boxes(font.build())
        };
        let entries = glyph_entries();
        for alone in [0, 1, 3] {
            let found = with(&entries, [60, 5, -30, 100, 7], alone);
            let moved = [
                Some([60, 0, 460, 700]),
                // Nothing is moved where nothing is drawn.
                Some([0; 4]),
                Some([-30, 0, 570, 700]),
                Some([100, 600, 250, 750]),
                // Not as its components, whose metrics it does not take.
                Some([7, 0, 607, 850]),
                None,
            ];
            assert_eq!(found, moved, "{alone}");
        }
        // `Á` with the metrics of its `A`, of its acute, of both, where the last one counts, and of
        // a component that takes those of the space, which has no box to be moved.
        let flagged = |first: bool, second: bool, component: u16| {
            let mut entries = entries.clone();
            let entry = &mut entries[4];
            let at = entry.len() - 8;
            entry[10] |= if first { 0x02 } else { 0 };
            entry[at] |= if second { 0x02 } else { 0 };
            entry[at + 2..at + 4].copy_from_slice(&component.to_be_bytes());
            entries
        };
        let bearings = [60, 5, -30, 120, 7];
        for (first, second, component, left) in [
            (true, false, 3, Some(-30)),
            (false, true, 3, Some(20)),
            (true, true, 3, Some(20)),
            (false, true, 1, Some(5)),
            // Itself, without an end, and a glyph that the font does not have.
            (false, true, 4, None),
            (false, true, 9, None),
        ] {
            let found = with(&flagged(first, second, component), bearings, 0)[4];
            assert_eq!(found, left.map(|x| [x, 0, x + 600, 850]), "{component}");
        }
        // Farther than font units reach.
        let far = with(&entries, [0, 0, i16::MAX, 0, i16::MIN], 0);
        assert_eq!((far[2], far[4]), (None, Some([i16::MIN, 0, -32168, 850])));
        // A component that is cut off.
        let mut cut = entries.to_vec();
        cut[4].pop();
        assert_eq!(with(&cut, bearings, 0)[4], None);
    }

    #[test]
    fn reads_few_components_for_the_place_of_a_glyph() {
        let most = usize::try_from(MAX_METRICS_COMPONENTS).unwrap();
        for (components, found) in [(most, true), (most + 1, false), (100_000, false)] {
            let mut entries = glyph_entries().to_vec();
            entries[4] = composite_of(&vec![2; components]);
            let face = FontFace::from_bytes(with_glyphs(&entries).build(), 0).unwrap();
            // The first question finds the tables, which reads every composite once.
            face.glyph_bounding_box(GlyphId::new(2));
            let before = COMPONENTS_READ.with(std::cell::Cell::get);
            let around = face.glyph_bounding_box(GlyphId::new(4));
            let read = COMPONENTS_READ.with(std::cell::Cell::get) - before;
            assert_eq!(
                (around.is_some(), read),
                (found, most as u64),
                "{components}"
            );
        }
    }

    #[test]
    fn follows_a_cff_outline_once_for_all_who_ask_for_its_box() {
        let face = crate::cff::tests::face_of_rectangles();
        let left = |face: &FontFace| {
            let state = face.subset_check().0.lock().unwrap();
            state.as_ref().unwrap().box_work
        };
        let leave = |work| {
            let mut state = face.subset_check().0.lock().unwrap();
            state.as_mut().unwrap().box_work = work;
        };
        let [first, second, third] = [1, 2, 3].map(GlyphId::new);
        let rectangle = Some(BoundingBox::new([100, 200, 140, 260]));
        let table = {
            face.glyph_bounding_box(GlyphId::NOTDEF);
            let state = face.subset_check().0.lock().unwrap();
            let tables = state.as_ref().unwrap().face.as_ref().unwrap();
            tables.cff.as_ref().unwrap().0.len()
        };
        // Each program is 8 operands and operators, and that of .notdef 1.
        let all = crate::cff::box_work(table) - 1;
        for _ in 0..3 {
            assert_eq!(face.glyph_bounding_box(first), rectangle);
            assert_eq!(face.clone().glyph_bounding_box(first), rectangle);
            assert_eq!(left(&face), all - 8);
        }
        // Once the work is used up, the boxes found stay, and a glyph without one is not
        // followed again.
        leave(7);
        assert_eq!(face.glyph_bounding_box(first), rectangle);
        assert_eq!(face.glyph_bounding_box(second), None);
        leave(100);
        assert_eq!(face.glyph_bounding_box(second), None);
        assert_eq!(left(&face), 100);
        assert_eq!(face.glyph_bounding_box(third), rectangle);
        assert_eq!(left(&face), 92);
        // What boxes read is apart from what the checks of a subset read, both ways.
        leave(0);
        let all = crate::cff::MAX_CHECK_WORK;
        let checks = |face: &FontFace| {
            let state = face.subset_check().0.lock().unwrap();
            let state = state.as_ref().unwrap();
            (state.steps, state.work)
        };
        assert_eq!(checks(&face), (crate::cff::MAX_STEPS - 1, all));
        face.check_subset_glyph(second).unwrap();
        assert_eq!(checks(&face), (crate::cff::MAX_STEPS - 9, all - 8));
        assert_eq!(left(&face), 0);
    }

    #[test]
    fn fails_a_glyph_whose_glyf_entry_cannot_be_read_and_the_glyphs_that_use_it() {
        // The acute's entry is one byte: too short for numberOfContours.
        let mut entries = glyph_entries();
        entries[3] = vec![0xFF];
        assert_eq!(
            subset_checks(&with_glyphs(&entries).build()),
            [
                Ok(()),
                Ok(()),
                Ok(()),
                Err("glyph 3: its glyf entry is too short for a glyph header".to_owned()),
                Err(
                    "glyph 4 uses glyph 3 as a component, and glyph 3: its glyf entry is too \
                     short for a glyph header"
                        .to_owned()
                ),
            ]
        );
        // A composite whose last component is cut off: the acute's offset is one byte short.
        let mut entries = glyph_entries();
        entries[4].pop();
        let checks = subset_checks(&with_glyphs(&entries).build());
        assert_eq!(checks[..4], [Ok(()), Ok(()), Ok(()), Ok(())]);
        assert_eq!(
            checks[4],
            Err("glyph 4: its composite glyph description is cut off".to_owned())
        );
        // A component past the glyphs, which `loca` has no entry for.
        let mut entries = glyph_entries();
        entries[4] = aacute_with(7);
        assert_eq!(
            subset_checks(&with_glyphs(&entries).build())[4],
            Err(
                "glyph 4 uses glyph 7 as a component, and glyph 7: its loca entries do not \
                 give a range of the glyf table"
                    .to_owned()
            )
        );
    }

    #[test]
    fn fails_a_composite_that_cycles_only_where_a_glyph_is_damaged() {
        // `Á` uses itself: the subsetter keeps it once.
        let mut entries = glyph_entries();
        entries[4] = aacute_with(4);
        assert_eq!(
            subset_checks(&with_glyphs(&entries).build()),
            vec![Ok(()); 5]
        );
    }

    #[test]
    fn fails_every_glyph_of_a_face_whose_notdef_cannot_go_into_a_subset() {
        let mut entries = glyph_entries();
        entries[0] = vec![0xFF];
        let checks = subset_checks(&with_glyphs(&entries).build());
        assert_eq!(checks.len(), 5);
        assert!(checks.iter().all(std::result::Result::is_err), "{checks:?}");
        // The error is the subset's, the same for every glyph.
        assert!(checks.iter().all(|check| check == &checks[0]), "{checks:?}");
    }

    #[test]
    fn fails_a_glyph_without_an_hmtx_entry_or_post_name() {
        // Two full metrics, then left side bearings for glyphs 2 and 3 only.
        let mut hhea = hhea();
        let at = hhea.len() - 2;
        hhea[at..].copy_from_slice(&2u16.to_be_bytes());
        let mut short = hmtx()[..8].to_vec();
        short.extend_from_slice(&[0, 0, 0, 100]);
        let font = TestFont::new("Check Sans")
            .with_table(b"hhea", hhea)
            .with_table(b"hmtx", short);
        if crate::FontFace::from_bytes(font.build(), 0).is_ok() {
            let checks = subset_checks(&font.build());
            assert_eq!(checks[..4], [Ok(()), Ok(()), Ok(()), Ok(())]);
            assert_eq!(
                checks[4],
                Err("glyph 4: it has no entry in the hmtx table".to_owned())
            );
        }
        // A `post` table of version 2 that names three glyphs.
        let checks = subset_checks(
            &TestFont::new("Check Sans")
                .with_table(b"post", post_naming(3))
                .build(),
        );
        assert_eq!(checks[..3], [Ok(()), Ok(()), Ok(())]);
        let unnamed = |glyph| {
            Err(format!(
                "glyph {glyph}: the post table names 3 glyphs, so it has no name for this one"
            ))
        };
        assert_eq!(checks[3], unnamed(3));
        // Glyph 4's own entry is read before its components'.
        assert_eq!(checks[4], unnamed(4));
    }

    #[test]
    fn keeps_what_it_found_for_the_clones_of_a_face() {
        let mut entries = glyph_entries();
        entries[3] = vec![0xFF];
        let face = crate::FontFace::from_bytes(with_glyphs(&entries).build(), 0).unwrap();
        let reason = |result: Result<()>| {
            std::error::Error::source(&result.unwrap_err())
                .unwrap()
                .to_string()
        };
        assert!(reason(face.check_subset_glyph(GlyphId::new(3))).starts_with("glyph 3: "));
        // Glyph 3 was found damaged, so glyph 4, checked on a clone, is not read again.
        let clone = face.clone();
        assert_eq!(
            reason(clone.check_subset_glyph(GlyphId::new(4))),
            "glyph 4 uses glyph 3 as a component, which cannot go into a subset"
        );
        assert_eq!(
            reason(face.check_subset_glyph(GlyphId::new(4))),
            reason(clone.check_subset_glyph(GlyphId::new(4)))
        );
        clone.check_subset_glyph(GlyphId::new(2)).unwrap();
        // A damaged component found by checking a glyph that uses it is kept too: the
        // space, made a composite of the acute, does not read it again.
        let mut space = glyph_entries()[4].clone();
        space.truncate(space.len() - 8);
        let at = space.len() - 6;
        space[at - 2..at].copy_from_slice(&0x0003u16.to_be_bytes());
        space[at..at + 2].copy_from_slice(&3u16.to_be_bytes());
        entries[1] = space;
        let face = crate::FontFace::from_bytes(with_glyphs(&entries).build(), 0).unwrap();
        assert!(
            reason(face.check_subset_glyph(GlyphId::new(4)))
                .ends_with("and glyph 3: its glyf entry is too short for a glyph header")
        );
        assert_eq!(
            reason(face.check_subset_glyph(GlyphId::new(1))),
            "glyph 1 uses glyph 3 as a component, which cannot go into a subset"
        );
        assert!(matches!(
            face.check_subset_glyph(GlyphId::new(5)),
            Err(Error::GlyphOutOfRange { glyph_count: 5, .. })
        ));
    }

    /// The table `tag` of the font `data`.
    fn table_of(data: &[u8], tag: &[u8; 4]) -> Vec<u8> {
        let count = usize::from(u16::from_be_bytes([data[4], data[5]]));
        (0..count)
            .map(|i| 12 + 16 * i)
            .find(|&at| &data[at..at + 4] == tag)
            .map(|at| {
                let offset = u32::from_be_bytes(data[at + 8..at + 12].try_into().unwrap()) as usize;
                let len = u32::from_be_bytes(data[at + 12..at + 16].try_into().unwrap()) as usize;
                data[offset..offset + len].to_vec()
            })
            .unwrap()
    }

    /// A font of `entries` as its glyphs: `loca` with 16-bit offsets where `short` (every
    /// entry then of even length), a full `hmtx` and `maxp` and `hhea` counting them.
    fn font_of(entries: &[Vec<u8>], short: bool) -> TestFont {
        let base = TestFont::new("Check Sans").build();
        let count = u16::try_from(entries.len()).unwrap();
        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        let offset = |loca: &mut Vec<u8>, at: usize| {
            if short {
                loca.extend_from_slice(&u16::try_from(at / 2).unwrap().to_be_bytes());
            } else {
                loca.extend_from_slice(&u32::try_from(at).unwrap().to_be_bytes());
            }
        };
        for entry in entries {
            offset(&mut loca, glyf.len());
            glyf.extend_from_slice(entry);
        }
        offset(&mut loca, glyf.len());
        let mut head = table_of(&base, b"head");
        head[50..52].copy_from_slice(&i16::from(!short).to_be_bytes());
        let mut maxp = table_of(&base, b"maxp");
        maxp[4..6].copy_from_slice(&count.to_be_bytes());
        let mut hhea = hhea();
        let at = hhea.len() - 2;
        hhea[at..].copy_from_slice(&count.to_be_bytes());
        TestFont::new("Check Sans")
            .with_table(b"glyf", glyf)
            .with_table(b"loca", loca)
            .with_table(b"head", head)
            .with_table(b"maxp", maxp)
            .with_table(b"hhea", hhea)
            .with_table(b"hmtx", [0x01, 0xF4, 0, 0].repeat(entries.len()))
    }

    /// The test font's glyphs, each padded to an even length.
    fn even_entries() -> Vec<Vec<u8>> {
        glyph_entries()
            .into_iter()
            .map(|mut entry| {
                entry.resize(entry.len().next_multiple_of(2), 0);
                entry
            })
            .collect()
    }

    #[test]
    fn reads_loca_with_16_bit_offsets() {
        assert_eq!(
            subset_checks(&font_of(&even_entries(), true).build()),
            vec![Ok(()); 5]
        );
        // The acute's entry ends before it starts: its offset and the next swapped.
        let font = font_of(&even_entries(), true).build();
        let mut loca = table_of(&font, b"loca");
        loca.swap(6, 8);
        loca.swap(7, 9);
        let checks = subset_checks(
            &font_of(&even_entries(), true)
                .with_table(b"loca", loca)
                .build(),
        );
        assert_eq!(
            checks[3],
            Err("glyph 3: its loca entries do not give a range of the glyf table".to_owned())
        );
    }

    #[test]
    fn keeps_what_it_found_of_glyphs_past_the_first_64() {
        // Glyph 1 is damaged and glyph 65 empty: finding 65 sound marks no other glyph.
        let mut entries = vec![Vec::new(); 70];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = vec![0xFF];
        let font = font_of(&entries, false).build();
        let checks = subset_checks(&font);
        assert!(checks[1].is_err() && checks[65].is_ok(), "{checks:?}");
        let face = crate::FontFace::from_bytes(font, 0).unwrap();
        face.check_subset_glyph(GlyphId::new(65)).unwrap();
        assert!(face.check_subset_glyph(GlyphId::new(1)).is_err());
    }

    #[test]
    fn reads_hmtx_entries_whole() {
        // With 4 full metrics, glyph 4 has a side bearing alone, 2 bytes: one byte short
        // fails it. (A table one byte short of its full metrics is not a face.)
        let font = |metrics: u16, len: usize| {
            let mut hhea = hhea();
            let at = hhea.len() - 2;
            hhea[at..].copy_from_slice(&metrics.to_be_bytes());
            let mut hmtx = hmtx();
            hmtx.truncate(len);
            TestFont::new("Check Sans")
                .with_table(b"hhea", hhea)
                .with_table(b"hmtx", hmtx)
                .build()
        };
        assert!(crate::FontFace::from_bytes(font(5, 19), 0).is_err());
        assert_eq!(subset_checks(&font(5, 20)), vec![Ok(()); 5]);
        assert_eq!(subset_checks(&font(4, 18)), vec![Ok(()); 5]);
        assert_eq!(
            subset_checks(&font(4, 17))[4],
            Err("glyph 4: it has no entry in the hmtx table".to_owned())
        );
    }

    #[test]
    fn reads_composite_scales_by_their_size() {
        // `Á` with a scale of each kind on its last component (flags 0x0008, 0x0040 and
        // 0x0080 with their 2, 4 and 8 bytes), and cut one byte short.
        for (flag, size) in [(0x0008u16, 2), (0x0040, 4), (0x0080, 8)] {
            let mut aacute = glyph_entries()[4].clone();
            let at = aacute.len() - 8;
            aacute[at..at + 2].copy_from_slice(&(0x0003 | flag).to_be_bytes());
            aacute.extend(vec![0x40; size]);
            let mut entries = glyph_entries();
            entries[4] = aacute.clone();
            assert_eq!(
                subset_checks(&with_glyphs(&entries).build())[4],
                Ok(()),
                "{flag:#06x}"
            );
            aacute.pop();
            entries[4] = aacute;
            assert_eq!(
                subset_checks(&with_glyphs(&entries).build())[4],
                Err("glyph 4: its composite glyph description is cut off".to_owned()),
                "{flag:#06x}"
            );
        }
        // numberOfContours 0 is a simple glyph, here of its header alone.
        let mut entries = glyph_entries();
        entries[3] = vec![0; 10];
        assert_eq!(
            subset_checks(&with_glyphs(&entries).build()),
            vec![Ok(()); 5]
        );
    }

    /// A composite glyph description of `components`, each with byte arguments.
    fn composite_of(components: &[u16]) -> Vec<u8> {
        let mut entry = vec![0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0];
        for (i, component) in components.iter().enumerate() {
            let flags: u16 = if i + 1 == components.len() {
                0x0002
            } else {
                0x0022
            };
            entry.extend_from_slice(&flags.to_be_bytes());
            entry.extend_from_slice(&component.to_be_bytes());
            entry.extend_from_slice(&[0, 0]);
        }
        entry
    }

    /// A font whose `maxp` counts `count` glyphs, of the glyphs `entries`, which may be
    /// more: `loca` and `hmtx` cover them all.
    fn font_past(entries: &[Vec<u8>], count: usize) -> Vec<u8> {
        let base = font_of(&entries[..count], false);
        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        for entry in entries {
            loca.extend_from_slice(&u32::try_from(glyf.len()).unwrap().to_be_bytes());
            glyf.extend_from_slice(entry);
        }
        loca.extend_from_slice(&u32::try_from(glyf.len()).unwrap().to_be_bytes());
        let mut hmtx = table_of(&base.build(), b"hmtx");
        hmtx.resize(hmtx.len() + 2 * (entries.len() - count), 0);
        base.with_table(b"glyf", glyf)
            .with_table(b"loca", loca)
            .with_table(b"hmtx", hmtx)
            .build()
    }

    /// 65,536 glyph entries, all empty but `.notdef`'s.
    fn every_id() -> Vec<Vec<u8>> {
        let mut entries = vec![Vec::new(); 65536];
        entries[0] = glyph_entries()[0].clone();
        entries
    }

    const ALL_IDS: &str = "the glyphs its components use take all 65536 glyph IDs with .notdef, \
                           more than the subsetter can number";

    #[test]
    fn fails_a_glyph_whose_components_take_every_glyph_id() {
        // Glyph 1 is a composite of the empty glyphs 2 to `last`, past the glyph count.
        let font = |last: u16| {
            let mut entries = every_id();
            entries[1] = composite_of(&(2..=last).collect::<Vec<_>>());
            font_past(&entries, 2)
        };
        // With .notdef, 65,535 glyph IDs subset; 65,536 do not, and are refused, not left
        // to the subsetter's panic.
        assert_eq!(subset_checks(&font(65534)), [Ok(()), Ok(())]);
        let checks = subset_checks(&font(65535));
        assert_eq!(checks[1], Err(format!("glyph 1 and {ALL_IDS}")));
        let face = crate::FontFace::from_bytes(font(65535), 0).unwrap();
        assert!(matches!(
            face.subset([GlyphId::new(1)]),
            Err(Error::SubsetUnsupported { .. })
        ));
        assert!(matches!(
            face.check_subset_glyph(GlyphId::new(1)),
            Err(Error::SubsetUnsupported { .. })
        ));
        // `.notdef` a composite of glyphs 2 to 65535: alone it subsets, and with glyph 1,
        // a simple glyph, it takes every ID.
        let mut entries = every_id();
        entries[0] = composite_of(&(2..=65535).collect::<Vec<_>>());
        entries[1] = glyph_entries()[2].clone();
        let checks = subset_checks(&font_past(&entries, 2));
        assert_eq!(checks[1], Err(format!("glyph 1 and {ALL_IDS}")));
    }

    #[test]
    fn numbers_glyph_ids_as_the_subsetter_reads_components() {
        // Glyph 1 uses glyphs 3 to 65535 and then glyph 2, which the subsetter reaches
        // first. It numbers a glyph whose entry `loca` gives no range, and the components
        // it can read of an entry cut off: either way every ID, and `subset` refuses it
        // rather than leave it to the subsetter's panic.
        let mut components: Vec<u16> = (3..=65535).collect();
        components.push(2);
        let mut entries = every_id();
        entries[1] = composite_of(&components);
        let no_range = {
            let font = font_past(&entries, 2);
            let mut loca = table_of(&font, b"loca");
            loca[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
            rebuild_with(&font, b"loca", loca)
        };
        let mut cut = entries.clone();
        cut[1].pop();
        for font in [no_range, font_past(&cut, 2)] {
            let face = crate::FontFace::from_bytes(font, 0).unwrap();
            assert!(matches!(
                face.subset([GlyphId::new(1)]),
                Err(Error::SubsetUnsupported { .. })
            ));
        }
        // A glyph too short for a header, reached first, ends the subsetter's closure with
        // an error of its own before it numbers every ID.
        // So does a composite whose header is cut off.
        for first in [vec![0xFF], vec![0xFF, 0xFF, 0, 0]] {
            let mut short = entries.clone();
            short[65535] = first;
            let face = crate::FontFace::from_bytes(font_past(&short, 2), 0).unwrap();
            assert!(matches!(
                face.subset([GlyphId::new(1)]),
                Err(Error::Subset { .. })
            ));
        }
    }

    #[test]
    fn checks_the_closure_in_the_order_the_glyphs_are_numbered() {
        // Glyph 1 uses glyphs 3 to 65535; glyph 2 is too short for a header. Numbered 2, 1,
        // the subsetter reads glyph 1's components before glyph 2 and would number every
        // ID, which the check refuses.
        let mut entries = every_id();
        entries[1] = composite_of(&(3..=65535).collect::<Vec<_>>());
        entries[2] = vec![0xFF];
        let face = crate::FontFace::from_bytes(font_past(&entries, 3), 0).unwrap();
        let mut budget = SubsetBudget::new(u64::MAX);
        let glyphs = [GlyphId::new(2), GlyphId::new(1)];
        assert!(matches!(
            face.subset_in_order_within(glyphs, &mut budget),
            Err(Error::SubsetUnsupported { .. })
        ));
        // By ID it reaches glyph 2 first, and fails with an error of its own.
        assert!(matches!(
            face.subset_within(glyphs, &mut budget),
            Err(Error::Subset { .. })
        ));
    }

    #[test]
    fn remembers_which_sound_glyphs_reach_past_the_glyph_count() {
        // Glyph 2 uses glyphs 3 to 65535, past the count: with .notdef 65,535 IDs, which
        // subset. Glyph 1 uses glyph 2: 65,536. Checked after glyph 2, its check does not
        // read glyph 2 again, and still numbers its closure.
        let mut entries = every_id();
        entries[1] = composite_of(&[2]);
        entries[2] = composite_of(&(3..=65535).collect::<Vec<_>>());
        let font = font_past(&entries, 3);
        let face = crate::FontFace::from_bytes(font.clone(), 0).unwrap();
        face.check_subset_glyph(GlyphId::new(2)).unwrap();
        assert!(matches!(
            face.check_subset_glyph(GlyphId::new(1)),
            Err(Error::SubsetUnsupported { .. })
        ));
        assert_eq!(
            subset_checks(&font)[1..],
            [Err(format!("glyph 1 and {ALL_IDS}")), Ok(())]
        );
    }

    #[test]
    fn numbers_a_closure_reading_each_glyph_once() {
        // Glyph 1 uses glyph 2 20,000 times, and glyph 2 uses glyph 3 as often. The
        // subsetter reads glyph 2 again each time it reaches it; that numbers nothing new,
        // and the numbering reads it once. The closure costs about 400 million: past the
        // limit.
        let mut entries = vec![Vec::new(); 4];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = composite_of(&[2; 20_000]);
        entries[2] = composite_of(&[3; 20_000]);
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        let tables = Tables::read(&face).unwrap();
        let glyf = tables.glyf.unwrap();
        let mut components = 100_000;
        assert_eq!(
            number_closure(&glyf, face.data(), &[0, 1], Some(&mut components)),
            Some(Numbering::Ends)
        );
        assert_eq!(components, 60_000);
        assert!(closure_cost(&glyf, face.data(), &[0, 1], None).unwrap() > MAX_CLOSURE_COST);
        // With none left, a composite is not read at all: here one whose header is cut off,
        // which ends the numbering when it is read.
        let mut entries = vec![Vec::new(); 2];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = vec![0xFF, 0xFF, 0, 0];
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        let glyf = Tables::read(&face).unwrap().glyf.unwrap();
        let mut none = 0;
        assert_eq!(
            number_closure(&glyf, face.data(), &[0, 1], Some(&mut none)),
            None
        );
        let mut one = 1;
        assert_eq!(
            number_closure(&glyf, face.data(), &[0, 1], Some(&mut one)),
            Some(Numbering::Ends)
        );
    }

    #[test]
    fn spends_the_components_a_numbering_could_not_finish() {
        // Glyph 2 uses glyph 4, past the count, 100 times; glyphs 1 and 3 each use glyph 2.
        let mut entries = vec![Vec::new(); 5];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = composite_of(&[2]);
        entries[2] = composite_of(&[4; 100]);
        entries[3] = composite_of(&[2]);
        let face = crate::FontFace::from_bytes(font_past(&entries, 4), 0).unwrap();
        // Glyph 2 follows its 100 components, and numbers its closure with them: 50 left.
        // Glyph 3 then cannot number glyph 2's again, and uses up what is left, so glyph 1
        // fails without reading glyph 2.
        let mut state = State::new(&face, 250);
        state.check(&face, 2).unwrap();
        assert_eq!(state.components, 50);
        assert!(matches!(
            state.check(&face, 3),
            Err(Error::TableOverLimit { .. })
        ));
        assert_eq!(state.components, 0);
        assert!(matches!(
            state.check(&face, 1),
            Err(Error::TableOverLimit { .. })
        ));
    }

    #[test]
    fn reads_notdefs_closure_up_to_the_glyph_count() {
        // .notdef uses glyph 65535, the first past a count of 65,535, and glyph 1 glyphs 2
        // to 65534: together every ID.
        let mut entries = every_id();
        entries[0] = composite_of(&[65535]);
        entries[1] = composite_of(&(2..=65534).collect::<Vec<_>>());
        let face = crate::FontFace::from_bytes(font_past(&entries, 65535), 0).unwrap();
        assert!(matches!(
            face.check_subset_glyph(GlyphId::new(1)),
            Err(Error::SubsetUnsupported { .. })
        ));
        assert!(face.subset([GlyphId::new(1)]).is_err());
        // .notdef uses glyph 2 twenty times, then glyphs 3 to 65535, past a count of 3.
        // Reading it stops at the first past the count: 21 components; with fewer left, it
        // counts as reaching past it, and glyph 1, which takes every ID with it, fails.
        let mut entries = every_id();
        let mut components = vec![2; 20];
        components.extend(3..=65535);
        entries[0] = composite_of(&components);
        entries[1] = glyph_entries()[2].clone();
        let face = crate::FontFace::from_bytes(font_past(&entries, 3), 0).unwrap();
        let state = State::new(&face, 100_000);
        assert!(state.notdef_past);
        assert_eq!(state.components, 100_000 - 21);
        let mut state = State::new(&face, 10);
        assert!(state.notdef_past);
        assert!(state.check(&face, 1).is_err());
        assert!(face.subset([GlyphId::new(1)]).is_err());
    }

    #[test]
    fn bounds_what_the_subsetters_closure_reads() {
        // .notdef uses glyph 1 three times, glyph 1 glyph 2 three times: .notdef costs
        // 1 × 4, glyph 1, named three times, 4 × 4, and glyph 2 4 × 1: 24. The subsetter
        // reads 19 times: .notdef and its 3 components, glyph 1 and its 3, glyph 2 three
        // times, and glyph 1 twice more.
        let mut entries = vec![Vec::new(); 3];
        entries[0] = composite_of(&[1; 3]);
        entries[1] = composite_of(&[2; 3]);
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        let glyf = Tables::read(&face).unwrap().glyf.unwrap();
        assert_eq!(closure_cost(&glyf, face.data(), &[0], None), Some(24));
        // Keeping glyph 2 alone costs no more than keeping it in the closure of .notdef.
        assert_eq!(closure_cost(&glyf, face.data(), &[2], None), Some(1));
        // The components read are taken off what is left, and none left gives `None`.
        let mut components = 6;
        assert_eq!(
            closure_cost(&glyf, face.data(), &[0], Some(&mut components)),
            Some(24)
        );
        assert_eq!(components, 0);
        let mut components = 5;
        assert_eq!(
            closure_cost(&glyf, face.data(), &[0], Some(&mut components)),
            None
        );
        assert_eq!(components, 0);
        // With none left, a composite is not read at all: here one whose header is cut off,
        // which reads as no components when it is read.
        let mut entries = vec![Vec::new(); 2];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = vec![0xFF, 0xFF, 0, 0];
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        let glyf = Tables::read(&face).unwrap().glyf.unwrap();
        assert_eq!(
            closure_cost(&glyf, face.data(), &[0, 1], Some(&mut 0)),
            None
        );
        // A simple glyph of no contours, with an instruction length and instructions after
        // its header, has no components.
        let mut entries = vec![Vec::new(); 2];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = [vec![0; 10], vec![0, 4, 0xB0, 0x01, 0xB0, 0x02]].concat();
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        let glyf = Tables::read(&face).unwrap().glyf.unwrap();
        assert_eq!(closure_cost(&glyf, face.data(), &[0, 1], None), Some(2));
    }

    #[test]
    fn reads_no_composite_once_the_components_are_used_up() {
        // With none left, the count reads no composite: once the components run out,
        // checking every glyph takes time in proportion to the face, not glyphs times
        // .notdef's components.
        let mut entries = vec![Vec::new(); 30_000];
        entries[0] = composite_of(&vec![1; 30_000]);
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        // Following .notdef's 30,000 components when the face is first checked leaves one.
        let mut state = State::new(&face, 30_001);
        let before = COMPONENTS_READ.with(std::cell::Cell::get);
        for glyph in 1..30_000 {
            assert!(state.check(&face, glyph).is_err());
        }
        assert_eq!(state.components, 0);
        // Reading .notdef's components again for each glyph would read 900 million of
        // them, over a minute in a debug build; the bound is a count, which does not
        // depend on the machine's load.
        let read = COMPONENTS_READ.with(std::cell::Cell::get) - before;
        assert!(read <= 60_000, "{read} components read");
    }

    #[test]
    fn refuses_a_closure_that_reads_more_than_the_subsetter_may() {
        // Glyph 3 uses glyph 1 `n` times, glyph 1 glyph 2 `n` times: the closure of glyph 3
        // and .notdef costs 1 + (n + 1) + (n + 1)² + (n + 1) = (n + 2)², 2²⁴ at n = 4094.
        let font = |n: usize| {
            let mut entries = vec![Vec::new(); 4];
            entries[0] = glyph_entries()[0].clone();
            entries[1] = composite_of(&vec![2; n]);
            entries[3] = composite_of(&vec![1; n]);
            font_of(&entries, false).build()
        };
        let face = crate::FontFace::from_bytes(font(4095), 0).unwrap();
        assert!(Tables::read(&face).unwrap().heavy);
        let refused = |result: Result<()>| {
            let err = result.unwrap_err();
            assert!(
                matches!(err, Error::TableOverLimit { table: "glyf", .. }),
                "{err}"
            );
            std::error::Error::source(&err).unwrap().to_string()
        };
        assert_eq!(
            refused(face.subset([GlyphId::new(3)]).map(|_| ())),
            format!(
                "the subsetter's glyph closure of the glyphs to keep may read the glyphs and \
                 their components 16785409 times, more than {MAX_CLOSURE_COST}"
            )
        );
        assert_eq!(
            refused(face.check_subset_glyph(GlyphId::new(3))),
            format!(
                "the subsetter's glyph closure of glyph 3 may read the glyphs and their \
                 components 16785409 times, more than {MAX_CLOSURE_COST}"
            )
        );
        face.check_subset_glyph(GlyphId::new(1)).unwrap();
        face.subset([GlyphId::new(1)]).unwrap();
        // The bound grows with the glyphs kept, so the checks agree with fresh subsets in
        // either order: glyph 1 passes after glyph 3 failed, and glyph 3 fails after glyph
        // 1 passed.
        let face = crate::FontFace::from_bytes(font(4095), 0).unwrap();
        assert!(face.check_subset_glyph(GlyphId::new(3)).is_err());
        face.check_subset_glyph(GlyphId::new(1)).unwrap();
        // At n = 4094 it costs the limit itself, and passes; the subsetter is not run on it
        // here.
        let face = crate::FontFace::from_bytes(font(4094), 0).unwrap();
        face.check_subset_glyph(GlyphId::new(3)).unwrap();
        check_subset_closure(&face, &[0, 3]).unwrap();
        // The check of glyph 3 follows its 4,094 components, and glyph 1's 4,094 (8,188),
        // and the count of its closure reads them again (16,376): within what the checks
        // may follow, or not.
        let mut state = State::new(&face, 10_000);
        let err = state.check(&face, 3).unwrap_err();
        assert!(
            std::error::Error::source(&err)
                .unwrap()
                .to_string()
                .contains("follows more than"),
            "{err}"
        );
        let mut state = State::new(&face, 20_000);
        state.check(&face, 3).unwrap();
        assert_eq!(20_000 - state.components, 16_376);
        // A face is heavy where (2 × components in all + 2) × (most in one + 1) is past the
        // limit: one composite of 2,896 components is, of 2,895 not; 128 composites of 255
        // and one of 128 (32,768 in all, 255 the most) are just past it, so neither the 2
        // nor the 1 can go; and the total is of all composites, the most of the largest.
        let heavy = |sizes: &[usize]| {
            let mut entries = vec![Vec::new(); sizes.len() + 2];
            entries[0] = glyph_entries()[0].clone();
            let target = u16::try_from(sizes.len() + 1).unwrap();
            for (i, &n) in sizes.iter().enumerate() {
                entries[i + 1] = composite_of(&vec![target; n]);
            }
            let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
            Tables::read(&face).unwrap().heavy
        };
        assert!(heavy(&[2896]));
        assert!(!heavy(&[2895]));
        let mut sizes = vec![255; 128];
        sizes.push(128);
        assert!(heavy(&sizes));
        assert!(heavy(&[2500, 1000]));
        assert!(heavy(&[1000, 2500]));
        // A face whose closures cannot cost that much is not counted for each glyph.
        let face = crate::FontFace::from_bytes(TestFont::new("Check Sans").build(), 0).unwrap();
        assert!(!Tables::read(&face).unwrap().heavy);
    }

    /// The font `data` with its table `tag` replaced by `table`, of the same length.
    fn rebuild_with(data: &[u8], tag: &[u8; 4], table: Vec<u8>) -> Vec<u8> {
        let mut data = data.to_vec();
        let count = usize::from(u16::from_be_bytes([data[4], data[5]]));
        let at = (0..count)
            .map(|i| 12 + 16 * i)
            .find(|&at| &data[at..at + 4] == tag)
            .unwrap();
        let offset = u32::from_be_bytes(data[at + 8..at + 12].try_into().unwrap()) as usize;
        data[offset..offset + table.len()].copy_from_slice(&table);
        data
    }

    #[test]
    fn bounds_the_work_of_glyphs_whose_components_pass_the_glyph_count() {
        // Glyph 1 uses glyph 2,001, past the count; glyphs 2 to 1,999 each use the next.
        // Checking glyph 1 first, then the chain from its end, follows each component once
        // more than the chain has: only glyph 1's check numbers its closure.
        let mut entries = vec![Vec::new(); 2002];
        entries[0] = glyph_entries()[0].clone();
        entries[1] = composite_of(&[2001]);
        for glyph in 2..1999u16 {
            entries[usize::from(glyph)] = composite_of(&[glyph + 1]);
        }
        let face = crate::FontFace::from_bytes(font_past(&entries, 2001), 0).unwrap();
        let mut state = State::new(&face, 10_000);
        state.check(&face, 1).unwrap();
        for glyph in (2..2000).rev() {
            state.check(&face, glyph).unwrap();
        }
        assert!(
            10_000 - state.components < 2_010,
            "{}",
            10_000 - state.components
        );
        // The numbering counts against the components the checks may follow.
        let mut state = State::new(&face, 1);
        assert!(matches!(
            state.check(&face, 1),
            Err(Error::TableOverLimit { .. })
        ));
    }

    #[test]
    fn keeps_what_it_found_of_glyphs_in_each_word_of_bits() {
        // Glyph 40 is empty and glyph 104 damaged: finding 40 sound marks no other glyph.
        let mut entries = vec![Vec::new(); 110];
        entries[0] = glyph_entries()[0].clone();
        entries[104] = vec![0xFF];
        let face = crate::FontFace::from_bytes(font_of(&entries, false).build(), 0).unwrap();
        face.check_subset_glyph(GlyphId::new(40)).unwrap();
        assert!(face.check_subset_glyph(GlyphId::new(104)).is_err());
    }

    #[test]
    fn reads_the_number_of_h_metrics_as_the_subsetter_does() {
        assert_eq!(number_of_h_metrics(&hhea()), Some(5));
        // A table too short to skip to it is read from its start: version 1.0 is 0x0001.
        assert_eq!(number_of_h_metrics(&hhea()[..33]), Some(1));
        assert_eq!(number_of_h_metrics(&[0]), None);
    }

    #[test]
    fn bounds_the_components_it_follows() {
        let face = crate::FontFace::from_bytes(TestFont::new("Check Sans").build(), 0).unwrap();
        // `Á` has two components: with room for one, its check fails, and no glyph is
        // taken as sound.
        let mut state = State::new(&face, 1);
        let err = state.check(&face, 4).unwrap_err();
        assert!(
            matches!(err, Error::TableOverLimit { table: "glyf", .. }),
            "{err}"
        );
        assert_eq!(
            std::error::Error::source(&err).unwrap().to_string(),
            "checking glyph 4 follows more than the 4194304 components of composite glyphs \
             the checks of one face may follow"
        );
        assert!(!is_marked(&state.sound, 2));
        state.check(&face, 2).unwrap();
        // With room for two, it passes, and its components are sound without another check.
        let mut state = State::new(&face, 2);
        state.check(&face, 4).unwrap();
        assert!(is_marked(&state.sound, 2) && is_marked(&state.sound, 3));
        assert_eq!(state.components, 0);
        state.check(&face, 4).unwrap();
    }
}
