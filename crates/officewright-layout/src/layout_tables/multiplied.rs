//! How much work one glyph can cause HarfRust when a font turns it into many, has a rule
//! apply other lookups to it again and again (#405), or has a lookup try thousands of rules
//! that do not match (#1034), read from the tables before the face is used.
//!
//! HarfRust's result shows none of it: glyphs can be joined into one again before it ends,
//! and a rule that does not match leaves nothing. The shaper can count such work as it goes,
//! but that costs time for every lookup and substitution, so it does so only for a face of
//! many lookups and one this module finds. What it finds is an upper bound, not what a text
//! takes: a face past the shaper's limit is watched, never refused for it.

use super::{Counter, each_aat_subtable, table_directory, u16_at, u32_at};

/// The work and glyphs past which this module counts no further.
const MOST: u64 = 1 << 20;

/// The most glyphs HarfRust keeps for each character of a long run (`MAX_LEN_FACTOR` in
/// harfrust 0.16.0).
const MOST_GLYPHS: u64 = 256;

/// The most steps this module takes to read the tables of a face, for each byte of its file,
/// with [`READING_FLOOR`] on top, and in all: a rule, a set of rules, a subtable, a record or
/// a glyph of a coverage each. What it has not read by then counts as [`MOST`]. Tables can
/// name the same rule or glyphs again and again, so that a small file would take long and its
/// [`Costs`] much memory. The real fonts measured take at most 0.9 steps for each byte of a
/// table and 84,345 in all (Noto Sans Grantha both; 992 files, 2026-12-28).
const STEPS_PER_BYTE: u64 = 4;
const MAX_STEPS: u64 = 1 << 20;

/// The glyphs at which the cost of a lookup changes that [`Costs`] keeps, for this many bytes
/// of the file one, with [`READING_FLOOR`] on top; a lookup that has more costs as much at
/// every glyph as at its costliest. The real fonts measured have at most one for each 9.8
/// bytes of a table (Noto Sans Phags-pa).
const BYTES_PER_CHANGE: usize = 4;

/// The steps and changes that the tables of a small file may take besides.
const READING_FLOOR: usize = 1 << 10;

/// How deep a rule may lead to lookups whose rules lead to others; deeper counts as
/// [`MOST`].
const MAX_DEPTH: usize = 8;

/// How many steps of a try count as a lookup's visit of a glyph. A step is a rule or ligature
/// HarfRust looks at, or a glyph it compares: 7 ns each at most, measured with HarfRust 0.16.0
/// in fonts made for it, so that eight take up to 61 ns, where the visit of a glyph a lookup
/// substitutes takes 20 to 25. As many as this module counts happen only in such a font: a real
/// one takes far less for the text that costs it most (Gulzar a twentieth).
const STEPS_PER_VISIT: u64 = 8;

/// The steps of a glyph that a rule gives by a coverage, which HarfRust searches: 9 to 17 ns.
const COVERAGE_STEPS: u64 = 3;

/// The steps of each subtable of a lookup after the first: HarfRust asks each whether it has
/// the glyph, 13 ns where its digest lets the glyph through.
const SUBTABLE_STEPS: u64 = 2;

/// The most visits that a lookup's tries at its costliest glyph may take for them to count at
/// every glyph: telling the glyphs apart takes longer than they do.
const SAME_FOR_ALL: u64 = 4;

/// What the lookups of a face can take.
#[derive(Debug, Default)]
pub(crate) struct Costs {
    /// The visits of a glyph by lookups that one glyph of a text may cause at most.
    pub(crate) per_glyph: u64,
    /// The lookups of `GSUB`, and of `GPOS`.
    substituting: Vec<Visit>,
    positioning: Vec<Visit>,
}

/// What a lookup that starts on a buffer of glyphs costs, in visits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Start {
    /// What it costs to visit all of them.
    pub(crate) visits: u64,
    /// What it took to find that out: the glyphs it was looked up for, each of which takes a
    /// search as long as a visit.
    pub(crate) finding: u64,
    /// What a visit costs at the glyph where it costs most.
    pub(crate) most: u64,
}

/// What a lookup's visit of a glyph costs, in visits of a lookup that has nothing to try:
/// the subtables, rules and ligatures it may try there without a match come on top. What the
/// lookups its rules apply cost does not.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Visit {
    /// What it costs at any glyph.
    any: u64,
    /// What it costs where it costs most.
    most: u64,
    /// What it costs more than at any at some: from each of these glyphs to the next. Few
    /// glyphs of a real font have many rules, but those can have thousands.
    more: Vec<(u32, u64)>,
}

impl Visit {
    /// A visit that costs `any` at every glyph.
    fn same(any: u64) -> Self {
        Self {
            any,
            most: any,
            more: Vec::new(),
        }
    }

    /// What it costs at `glyph`.
    fn at(&self, glyph: u32) -> u64 {
        let next = self.more.partition_point(|&(from, _)| from <= glyph);
        let more = next.checked_sub(1).and_then(|last| self.more.get(last));
        self.any + more.map_or(0, |&(_, more)| more)
    }
}

impl Costs {
    fn lookup(&self, substituting: bool, index: usize) -> Option<&Visit> {
        if substituting {
            self.substituting.get(index)
        } else {
            self.positioning.get(index)
        }
    }

    /// What lookup `index` of `GSUB`, or of `GPOS` if not `substituting`, costs that starts on
    /// `glyphs`.
    pub(crate) fn start(
        &self,
        substituting: bool,
        index: usize,
        glyphs: impl ExactSizeIterator<Item = u32>,
    ) -> Start {
        let count = u64::try_from(glyphs.len()).unwrap_or(u64::MAX);
        let Some(visit) = self.lookup(substituting, index) else {
            return Start {
                visits: count,
                finding: 0,
                most: 1,
            };
        };
        let (visits, finding) = if visit.more.is_empty() {
            (count.saturating_mul(visit.any), 0)
        } else {
            let all = glyphs.fold(0, |all: u64, glyph| all.saturating_add(visit.at(glyph)));
            (all, count)
        };
        Start {
            visits,
            finding,
            most: visit.most,
        }
    }

    /// What a visit of that lookup costs at the glyph where it costs most.
    pub(crate) fn most(&self, substituting: bool, index: usize) -> u64 {
        self.lookup(substituting, index)
            .map_or(1, |visit| visit.most)
    }
}

/// What the lookups of face `index` of the font file `data` can take. One glyph of a text
/// causes at most the visits of the lookups of `GSUB` and `GPOS`, once for each feature that
/// has them, as HarfRust may apply each in a stage of its own, and of those their rules lead
/// to, times the glyphs `GSUB` can turn one into. An AAT table that inserts glyphs counts as
/// [`MOST`], and so does a table with feature variations, whose features this module does
/// not read: they may have a lookup in more features than the feature list does.
pub(crate) fn costs(data: &[u8], index: u32) -> Costs {
    read(data, index, true)
}

/// [`Costs::per_glyph`] at most, read in a third to half the time: with the rules of every
/// lookup's costliest glyph, as if one glyph had them all.
pub(crate) fn most_per_glyph(data: &[u8], index: u32) -> u64 {
    read(data, index, false).per_glyph
}

/// [`costs`], or, unless `by_glyph`, what the lookups cost with the most each tries at any
/// glyph counted at every glyph.
fn read(data: &[u8], index: u32, by_glyph: bool) -> Costs {
    let mut costs = Costs::default();
    let Some(directory) = table_directory(data, index) else {
        return costs;
    };
    let tables = u16_at(data, directory.saturating_add(4)).unwrap_or(0);
    let (mut glyphs, mut work) = (1, 0);
    let mut unbounded = false;
    // For all tables together, since the limit is that of the file.
    let mut left = Reading::of(data.len());
    for i in 0..usize::from(tables) {
        let record = directory.saturating_add(12 + 16 * i);
        let Some(tag) = data.get(record..record.saturating_add(4)) else {
            break;
        };
        let range = u32_at(data, record.saturating_add(8))
            .zip(u32_at(data, record.saturating_add(12)))
            .and_then(|(offset, length)| {
                let from = usize::try_from(offset).ok()?;
                let to = from.checked_add(usize::try_from(length).ok()?)?;
                Some((from, to.min(data.len())))
            });
        let Some((from, to)) = range else {
            continue;
        };
        match tag {
            b"GSUB" | b"GPOS" => {
                let Some(table) = data.get(from..to) else {
                    continue;
                };
                unbounded |= varies(table);
                let mut lookups = Lookups::new(table, tag == b"GSUB", left);
                lookups.by_glyph = by_glyph;
                let reach = lookups.all();
                left = lookups.left;
                glyphs = reach.glyphs.max(glyphs);
                work = reach.work.saturating_add(work);
                if tag == b"GSUB" {
                    costs.substituting = lookups.visits;
                } else {
                    costs.positioning = lookups.visits;
                }
            }
            // The kind of a subtable is the low byte of its coverage in `morx` and the low
            // three bits in `mort`; 5 is insertion.
            b"morx" | b"mort" => {
                let (at, mask) = if tag == b"morx" { (7, 0xFF) } else { (3, 7) };
                each_aat_subtable(data, (from, to), tag, |subtable| {
                    let kind = subtable.checked_add(at).and_then(|at| data.get(at));
                    unbounded |= kind.is_some_and(|kind| kind & mask == 5);
                });
            }
            _ => {}
        }
    }
    costs.per_glyph = if unbounded {
        MOST
    } else {
        glyphs.min(MOST_GLYPHS).saturating_mul(work).min(MOST)
    };
    costs
}

/// The steps a subtable takes at a glyph of its first coverage when nothing matches.
enum Tries {
    /// As many at each.
    Same(u64),
    /// Those of the glyph's own set, by its place in the coverage.
    ByPlace(Vec<u64>),
    /// Those of the set of the glyph's class, by the class definition at this place.
    ByClass(Vec<u64>, usize),
}

impl Tries {
    const NONE: Self = Self::Same(0);

    /// The steps at the glyph with the most.
    fn most(&self) -> u64 {
        match self {
            Self::Same(steps) => *steps,
            Self::ByPlace(sets) | Self::ByClass(sets, _) => sets.iter().copied().max().unwrap_or(0),
        }
    }
}

/// Whether the `GSUB` or `GPOS` table `table` has feature variations, which its header
/// names from version 1.1 on.
fn varies(table: &[u8]) -> bool {
    u16_at(table, 0) == Some(1)
        && u16_at(table, 2).is_some_and(|minor| minor >= 1)
        && u32_at(table, 10).is_some_and(|offset| offset != 0)
}

/// What one glyph can become and cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reach {
    glyphs: u64,
    work: u64,
}

impl Reach {
    const MOST: Self = Self {
        glyphs: MOST,
        work: MOST,
    };

    /// A lookup that keeps a glyph one glyph, applies no other and has little to try.
    const ONE: Self = Self { glyphs: 1, work: 1 };

    /// The larger of both, each for itself.
    fn max(self, other: Self) -> Self {
        Self {
            glyphs: self.glyphs.max(other.glyphs),
            work: self.work.max(other.work),
        }
    }
}

/// The steps it takes to find the class of a glyph in the class definition at `at` of `table`,
/// for each glyph a rule gives by a class: one for each two times that the search halves the
/// ranges, as HarfRust takes 40 ns among 3,000 and among 5,000 of them and 30 among 1,500. It
/// remembers the classes of some glyphs, but not of those before the ones a rule takes, nor in
/// every subtable, nor each class (`SyllableSlot`, `MAX_CACHED_SUBTABLES` and `MappingCache` in
/// harfrust 0.16.0), so all count as searched for.
fn class_steps(table: &[u8], at: usize) -> u64 {
    let ranges = match u16_at(table, at) {
        Some(2) => u16_at(table, at.saturating_add(2)).unwrap_or(0),
        _ => 0,
    };
    let halvings = ranges.checked_ilog2().map_or(0, |halvings| halvings + 1);
    u64::from(halvings / 2).max(1)
}

/// The class of `glyph` in the class definition at `at` of `table`: 0 where it gives none.
fn class_of(table: &[u8], at: usize, glyph: u16) -> u16 {
    let field = |bytes: usize| u16_at(table, at.saturating_add(bytes)).unwrap_or(0);
    match field(0) {
        // The first glyph, a count, and the class of each from there.
        1 => glyph
            .checked_sub(field(2))
            .filter(|&place| place < field(4))
            .map_or(0, |place| field(6 + 2 * usize::from(place))),
        // Ranges in order, each a first glyph, a last and their class.
        2 => {
            let (mut low, mut high) = (0, usize::from(field(2)));
            while low < high {
                let middle = usize::midpoint(low, high);
                let range = 4 + 6 * middle;
                if glyph < field(range) {
                    high = middle;
                } else if glyph > field(range + 2) {
                    low = middle + 1;
                } else {
                    return field(range + 4);
                }
            }
            0
        }
        _ => 0,
    }
}

/// What this module may still read of a face.
#[derive(Clone, Copy, Debug)]
struct Reading {
    steps: u64,
    /// The changes its [`Costs`] may still keep.
    changes: usize,
}

impl Reading {
    /// For a file of `bytes` bytes.
    fn of(bytes: usize) -> Self {
        let steps = u64::try_from(bytes)
            .unwrap_or(u64::MAX)
            .saturating_mul(STEPS_PER_BYTE)
            .saturating_add(READING_FLOOR as u64);
        Self {
            steps: steps.min(MAX_STEPS),
            changes: bytes / BYTES_PER_CHANGE + READING_FLOOR,
        }
    }
}

/// The lookups of a `GSUB` or `GPOS` table.
struct Lookups<'a> {
    counter: Counter<'a>,
    /// Where the lookup list is.
    list: usize,
    /// What each lookup makes, once it is worked out; one that is being worked out counts as
    /// [`MOST`], so that lookups that lead to themselves do.
    known: Vec<Option<Reach>>,
    /// What each lookup's own visit of a glyph costs.
    visits: Vec<Visit>,
    /// Whether glyphs are told apart in them.
    by_glyph: bool,
    left: Reading,
}

impl<'a> Lookups<'a> {
    fn new(table: &'a [u8], gsub: bool, left: Reading) -> Self {
        let counter = Counter::new(table, gsub);
        // Offset 0: no lookup list.
        let list = counter.offset(0, 8).filter(|&list| list != 0);
        let count = list.and_then(|list| u16_at(table, list)).unwrap_or(0);
        // The list may say it has more than the table has room for.
        let room = table.len().saturating_sub(list.unwrap_or(0)) / 2;
        let count = usize::from(count).min(room);
        Self {
            list: list.unwrap_or(0),
            counter,
            known: vec![None; count],
            visits: vec![Visit::same(1); count],
            by_glyph: true,
            left,
        }
    }

    /// What all the lookups can make of one glyph, one after another.
    fn all(&mut self) -> Reach {
        let uses = self.uses();
        let mut all = Reach { glyphs: 1, work: 0 };
        for (index, (_, uses)) in (0..=u16::MAX).zip(uses) {
            let one = self.lookup(index, 0);
            // A lookup no feature names may still be one of a feature variation.
            let uses = uses.max(1);
            all.work = one
                .work
                .saturating_mul(uses)
                .saturating_add(all.work)
                .min(MOST);
            for _ in 0..uses {
                if one.glyphs == 1 || all.glyphs >= MOST_GLYPHS {
                    break;
                }
                all.glyphs = all.glyphs.saturating_mul(one.glyphs).min(MOST);
            }
        }
        all
    }

    /// How many features have each lookup, features of one tag that follow each other
    /// counted once: HarfRust merges those of a tag, and may apply those of another in
    /// another stage. With the tag of the last feature that has it.
    fn uses(&mut self) -> Vec<([u8; 4], u64)> {
        let mut uses = vec![([0; 4], 0_u64); self.known.len()];
        let table = self.counter.table;
        let Some(list) = self.counter.offset(0, 6).filter(|&list| list != 0) else {
            return uses;
        };
        for i in 0..usize::from(u16_at(table, list).unwrap_or(0)) {
            let record = list.saturating_add(2 + 6 * i);
            let tag = table
                .get(record..record.saturating_add(4))
                .and_then(|tag| <[u8; 4]>::try_from(tag).ok());
            let Some((tag, feature)) = tag.zip(u16_at(table, record.saturating_add(4))) else {
                break;
            };
            let feature = list.saturating_add(usize::from(feature));
            let count = u16_at(table, feature.saturating_add(2)).unwrap_or(0);
            for j in 0..usize::from(count) {
                if !self.step() {
                    return uses;
                }
                let Some(index) = u16_at(table, feature.saturating_add(4 + 2 * j)) else {
                    break;
                };
                if let Some(entry) = uses.get_mut(usize::from(index)) {
                    if entry.1 == 0 || entry.0 != tag {
                        *entry = (tag, entry.1.saturating_add(1));
                    }
                }
            }
        }
        uses
    }

    /// Takes a step; returns whether it was still allowed.
    fn step(&mut self) -> bool {
        self.steps(1)
    }

    /// Takes `count` steps; returns whether they were still allowed.
    fn steps(&mut self, count: u64) -> bool {
        let left = self.left.steps.checked_sub(count);
        self.left.steps = left.unwrap_or(0);
        left.is_some()
    }

    /// What lookup `index` can make of one glyph, reached through `depth` others.
    fn lookup(&mut self, index: u16, depth: usize) -> Reach {
        match self.known.get_mut(usize::from(index)) {
            Some(Some(reach)) => return *reach,
            // The table does not have it.
            None => return Reach::ONE,
            Some(_) if depth > MAX_DEPTH => return Reach::MOST,
            Some(known) => *known = Some(Reach::MOST),
        }
        if let Some(visits) = self.visits.get_mut(usize::from(index)) {
            *visits = Visit::same(MOST);
        }
        let mut reach = Reach::ONE;
        let mut subtables = 0_u64;
        let mut tried = Vec::new();
        if let Some(lookup) = self.counter.offset(self.list, 2 + 2 * usize::from(index)) {
            let kind = u16_at(self.counter.table, lookup).unwrap_or(0);
            for subtable in self.counter.offsets(lookup, 4, 6) {
                if !self.step() {
                    return Reach::MOST;
                }
                subtables += 1;
                let (one, tries) = self.subtable(kind, subtable, depth);
                reach = reach.max(one);
                if tries.most() > 0 {
                    if let Some(coverage) = self.counter.first_coverage(kind, subtable, false) {
                        tried.push((coverage, tries));
                    }
                }
            }
        }
        let subtables = SUBTABLE_STEPS * subtables.saturating_sub(1);
        let visit = self.visit(1 + subtables / STEPS_PER_VISIT, &tried);
        reach.work = reach.work.saturating_add(visit.most - 1).min(MOST);
        if let Some(visits) = self.visits.get_mut(usize::from(index)) {
            *visits = visit;
        }
        if let Some(known) = self.known.get_mut(usize::from(index)) {
            *known = Some(reach);
        }
        reach
    }

    /// What the visit of a lookup costs that costs `any` at every glyph and tries `tried`:
    /// subtables, each given by where its first coverage is and what it tries at a glyph of
    /// it. The most each can take counts at every glyph where their coverages are more than
    /// this module reads.
    fn visit(&mut self, any: u64, tried: &[(usize, Tries)]) -> Visit {
        let all = tried
            .iter()
            .fold(0_u64, |all, (_, tries)| all.saturating_add(tries.most()));
        let all = (all / STEPS_PER_VISIT).min(MOST);
        if all <= SAME_FOR_ALL || !self.by_glyph {
            return Visit::same(any + all);
        }
        let table = self.counter.table;
        // Where a subtable's steps begin to count, and where they no longer do.
        let mut changes: Vec<(u32, i64)> = Vec::new();
        let mut count = |first: u32, last: u32, steps: u64| {
            let steps = i64::try_from(steps.min(MOST)).unwrap_or(i64::MAX);
            if first <= last && steps > 0 {
                changes.push((first, steps));
                changes.push((last + 1, -steps));
            }
        };
        for (at, tries) in tried {
            let ranges = u16_at(table, *at) == Some(2);
            let size = if ranges { 6 } else { 2 };
            for i in 0..u16_at(table, at.saturating_add(2)).unwrap_or(0) {
                if !self.step() {
                    return Visit::same(any + all);
                }
                let record = at.saturating_add(4 + size * usize::from(i));
                let field = |bytes: usize| u16_at(table, record.saturating_add(bytes));
                // A range gives its first and last glyph and the place of the first.
                let range = if ranges {
                    field(0).zip(field(2)).zip(field(4))
                } else {
                    field(0).map(|glyph| ((glyph, glyph), i))
                };
                let Some(((first, last), place)) = range else {
                    break;
                };
                if let Tries::Same(steps) = tries {
                    count(u32::from(first), u32::from(last), *steps);
                    continue;
                }
                let search = match tries {
                    Tries::ByClass(_, classes) => class_steps(table, *classes),
                    Tries::Same(_) | Tries::ByPlace(_) => 1,
                };
                for glyph in first..=last {
                    if !self.steps(search) {
                        return Visit::same(any + all);
                    }
                    let steps = match tries {
                        Tries::Same(steps) => Some(steps),
                        Tries::ByPlace(sets) => {
                            sets.get(usize::from(place) + usize::from(glyph - first))
                        }
                        Tries::ByClass(sets, classes) => {
                            sets.get(usize::from(class_of(table, *classes, glyph)))
                        }
                    };
                    count(
                        u32::from(glyph),
                        u32::from(glyph),
                        steps.copied().unwrap_or(0),
                    );
                }
            }
        }
        changes.sort_unstable();
        let mut more: Vec<(u32, u64)> = Vec::new();
        let mut now = 0_i64;
        for (glyph, change) in changes {
            now = now.saturating_add(change);
            let visits = u64::try_from(now).unwrap_or(0) / STEPS_PER_VISIT;
            match more.last_mut() {
                Some(last) if last.0 == glyph => last.1 = visits,
                Some(last) if last.1 == visits => {}
                _ => more.push((glyph, visits)),
            }
        }
        let most = any + more.iter().map(|&(_, more)| more).max().unwrap_or(0);
        if most - any <= SAME_FOR_ALL {
            return Visit::same(most);
        }
        let Some(left) = self.left.changes.checked_sub(more.len()) else {
            return Visit::same(most);
        };
        self.left.changes = left;
        // It may be kept as long as the layout.
        more.shrink_to_fit();
        Visit { any, most, more }
    }

    /// What the subtable at `at` of lookup type `kind` can make of one glyph, and what it
    /// tries.
    fn subtable(&mut self, kind: u16, at: usize, depth: usize) -> (Reach, Tries) {
        let table = self.counter.table;
        let extension = if self.counter.gsub { 7 } else { 9 };
        let (kind, at) = if kind == extension {
            let target = u16_at(table, at.saturating_add(2));
            let offset = u32_at(table, at.saturating_add(4))
                .and_then(|offset| at.checked_add(usize::try_from(offset).ok()?));
            match target.zip(offset) {
                Some(target) => target,
                None => return (Reach::ONE, Tries::NONE),
            }
        } else {
            (kind, at)
        };
        // Where a context's count of rule sets and their offsets are, and whether its rules
        // look at the text around the glyphs they take; and the field of the class
        // definition of the glyphs they take, where they give glyphs by classes.
        let (sets, chained, classes) = match (self.counter.gsub, kind, u16_at(table, at)) {
            (true, 2, _) => return (self.sequences(at), Tries::NONE),
            (true, 4, Some(1)) => return (Reach::ONE, self.ligatures(at)),
            (true, 5, Some(1)) | (false, 7, Some(1)) => ((4, 6), false, None),
            (true, 5, Some(2)) | (false, 7, Some(2)) => ((6, 8), false, Some(4)),
            (true, 6, Some(1)) | (false, 8, Some(1)) => ((4, 6), true, None),
            (true, 6, Some(2)) | (false, 8, Some(2)) => ((10, 12), true, Some(6)),
            // Contexts by coverages: the subtable is the one rule.
            (true, 5, Some(3)) | (false, 7, Some(3)) => {
                let glyphs = u16_at(table, at.saturating_add(2)).unwrap_or(0);
                let records = at.saturating_add(4);
                return (
                    self.records(records, 2 * usize::from(glyphs), depth),
                    Tries::Same(COVERAGE_STEPS * u64::from(glyphs)),
                );
            }
            (true, 6, Some(3)) | (false, 8, Some(3)) => {
                let (reach, steps) =
                    self.chained_rule(at.saturating_add(2), 0, [COVERAGE_STEPS; 3], depth);
                return (reach, Tries::Same(steps));
            }
            // The one that goes backwards: coverages before and after the glyph.
            (true, 8, Some(1)) => {
                let before = u16_at(table, at.saturating_add(4)).unwrap_or(0);
                let after = at.saturating_add(6 + 2 * usize::from(before));
                let after = u16_at(table, after).unwrap_or(0);
                let glyphs = u64::from(before) + u64::from(after);
                return (Reach::ONE, Tries::Same(COVERAGE_STEPS * glyphs));
            }
            _ => return (Reach::ONE, Tries::NONE),
        };
        // The steps of each glyph a rule lists: before those it takes, of those, and after them.
        let each = match (classes, chained) {
            (None, _) => [1; 3],
            // A context that is not chained has the one class definition.
            (Some(field), false) => [self.class_steps(at, field); 3],
            (Some(field), true) => [field - 2, field, field + 2].map(|f| self.class_steps(at, f)),
        };
        let [_, taken, _] = each;
        let mut reach = Reach::ONE;
        let mut tries = Vec::new();
        for set in self.counter.offsets(at, sets.0, sets.1) {
            if !self.step() {
                return (Reach::MOST, Tries::Same(MOST));
            }
            let mut steps = 0_u64;
            // Offset 0: no rules for the glyph or class.
            if set == at {
                tries.push(0);
                continue;
            }
            for rule in self.counter.offsets(set, 0, 2) {
                if !self.step() {
                    return (Reach::MOST, Tries::Same(MOST));
                }
                let (one, tried) = if chained {
                    self.chained_rule(rule, 1, each, depth)
                } else {
                    // The first glyph is the one the set is for.
                    let glyphs = u16_at(table, rule).unwrap_or(0).saturating_sub(1);
                    let records = rule.saturating_add(2);
                    (
                        self.records(records, 2 * usize::from(glyphs), depth),
                        taken * u64::from(glyphs),
                    )
                };
                reach = reach.max(one);
                steps = steps.saturating_add(1 + tried);
            }
            tries.push(steps);
        }
        let tries = match classes.and_then(|field| self.counter.offset(at, field)) {
            // Null: every glyph is of class 0.
            Some(classes) if classes == at => {
                Tries::Same(tries.first().copied().unwrap_or_default())
            }
            Some(classes) => Tries::ByClass(tries, classes),
            None => Tries::ByPlace(tries),
        };
        (reach, tries)
    }

    /// The steps of a glyph that a rule of the context at `at` gives by a class of the class
    /// definition its field `field` leads to.
    fn class_steps(&self, at: usize, field: usize) -> u64 {
        match self.counter.offset(at, field) {
            Some(classes) if classes != at => class_steps(self.counter.table, classes),
            // Null: every glyph is of class 0.
            _ => 1,
        }
    }

    /// What the ligature substitution at `at` tries: every ligature that begins with the
    /// glyph, and the glyphs each joins to it.
    fn ligatures(&mut self, at: usize) -> Tries {
        let mut tries = Vec::new();
        for set in self.counter.offsets(at, 4, 6) {
            if !self.step() {
                return Tries::Same(MOST);
            }
            let mut steps = 0_u64;
            for ligature in self.counter.offsets(set, 0, 2) {
                if !self.step() {
                    return Tries::Same(MOST);
                }
                // The count holds the first glyph, in whose place the ligature counts.
                let glyphs = u16_at(self.counter.table, ligature.saturating_add(2)).unwrap_or(0);
                steps = steps.saturating_add(u64::from(glyphs));
            }
            tries.push(steps);
        }
        Tries::ByPlace(tries)
    }

    /// The longest sequence the multiple substitution at `at` turns a glyph into.
    fn sequences(&mut self, at: usize) -> Reach {
        let mut reach = Reach::ONE;
        for sequence in self.counter.offsets(at, 4, 6) {
            if !self.step() {
                return Reach::MOST;
            }
            let glyphs = u16_at(self.counter.table, sequence).unwrap_or(0);
            reach.glyphs = reach.glyphs.max(u64::from(glyphs));
        }
        reach
    }

    /// What the chained rule whose count of glyphs before is at `at` makes of one glyph, and
    /// the steps it takes for the glyphs it lists: `each` for one before those it takes, one of
    /// them and one after them. The count of the glyphs it takes counts `implied` that it does
    /// not list.
    fn chained_rule(
        &mut self,
        at: usize,
        implied: u16,
        each: [u64; 3],
        depth: usize,
    ) -> (Reach, u64) {
        let table = self.counter.table;
        let after = |at: usize, count: u16| at.saturating_add(2 + 2 * usize::from(count));
        let earlier = u16_at(table, at).unwrap_or(0);
        let input = after(at, earlier);
        let taken = u16_at(table, input).unwrap_or(0).saturating_sub(implied);
        let ahead = after(input, taken);
        let later = u16_at(table, ahead).unwrap_or(0);
        let reach = self.records(after(ahead, later), 0, depth);
        let lists = each.into_iter().zip([earlier, taken, later]);
        let steps = lists.map(|(each, glyphs)| each * u64::from(glyphs)).sum();
        (reach, steps)
    }

    /// What the lookups of a rule make of one glyph, their count at `at` and their records
    /// `skipped` bytes after it: each applies at one glyph, so it adds the glyphs it makes
    /// of it, and does not multiply those there are.
    fn records(&mut self, at: usize, skipped: usize, depth: usize) -> Reach {
        let table = self.counter.table;
        let mut reach = Reach::ONE;
        for i in 0..usize::from(u16_at(table, at).unwrap_or(0)) {
            if !self.step() {
                return Reach::MOST;
            }
            let record = at.saturating_add(2 + skipped + 4 * i);
            let Some(index) = u16_at(table, record.saturating_add(2)) else {
                break;
            };
            let nested = self.lookup(index, depth + 1);
            reach.glyphs = reach
                .glyphs
                .saturating_add(nested.glyphs.saturating_sub(1))
                .min(MOST);
            reach.work = reach.work.saturating_add(nested.work).min(MOST);
        }
        reach
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{
        joins, minimal, multiplies, swaps, swaps_again, with_lookups, with_table,
    };

    fn be(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn work_per_glyph(data: &[u8], index: u32) -> u64 {
        costs(data, index).per_glyph
    }

    /// What the lookups `lookups` of the test font can take, all applied.
    fn costs_of(lookups: &[Vec<u8>]) -> Costs {
        let applied: Vec<u16> = (0..).take(lookups.len()).collect();
        costs(&with_lookups(minimal(), lookups, &applied), 0)
    }

    /// The bound for the test font with those lookups.
    fn of(lookups: &[Vec<u8>]) -> u64 {
        costs_of(lookups).per_glyph
    }

    /// A lookup of type `kind` with the subtables `subtables`.
    fn lookup(kind: u16, subtables: &[Vec<u8>]) -> Vec<u8> {
        let count = u16::try_from(subtables.len()).expect("few");
        let mut lookup = be(&[kind, 0, count]);
        let mut offset = 6 + 2 * subtables.len();
        for subtable in subtables {
            lookup.extend(be(&[u16::try_from(offset).expect("small")]));
            offset += subtable.len();
        }
        lookup.extend(subtables.concat());
        lookup
    }

    /// A subtable of format `format` whose fields are its coverage's offset, those of
    /// `parts` and the offsets of the sets `sets`, each of so many entries that share the
    /// entry `entry`; `None` for a set of offset 0. The coverage and `parts` follow.
    fn by_sets(
        format: u16,
        coverage: &[u16],
        parts: &[&[u16]],
        sets: &[Option<u16>],
        entry: &[u16],
    ) -> Vec<u8> {
        let mut at = 2 * (3 + parts.len() + sets.len());
        let mut fields = vec![format];
        let mut body = Vec::new();
        for part in std::iter::once(&coverage).chain(parts) {
            // An empty part is one the subtable does not have.
            fields.push(if part.is_empty() {
                0
            } else {
                u16::try_from(at).expect("small")
            });
            body.extend_from_slice(part);
            at += 2 * part.len();
        }
        fields.push(u16::try_from(sets.len()).expect("few"));
        for set in sets {
            let Some(entries) = *set else {
                fields.push(0);
                continue;
            };
            fields.push(u16::try_from(at).expect("small"));
            body.push(entries);
            body.extend(vec![2 + 2 * entries; usize::from(entries)]);
            body.extend_from_slice(entry);
            at += 2 * (1 + usize::from(entries) + entry.len());
        }
        fields.extend(body);
        be(&fields)
    }

    /// What lookup 0 of those costs at each of the glyphs 2 to 5.
    fn at_each(lookups: &[Vec<u8>]) -> [u64; 4] {
        let costs = costs_of(lookups);
        [2, 3, 4, 5].map(|glyph| costs.start(true, 0, std::iter::once(glyph)).visits)
    }

    #[test]
    fn each_lookup_visits_each_glyph_a_glyph_can_become() {
        assert_eq!(work_per_glyph(&minimal(), 0), 0);
        assert_eq!(of(&[swaps()]), 1);
        assert_eq!(of(&[swaps(), swaps(), joins(3)]), 3);
        assert_eq!(of(&[multiplies(2, 5), swaps(), joins(3)]), 15);
        // One multiplication after another, up to what HarfRust keeps.
        assert_eq!(of(&[multiplies(2, 5), multiplies(3, 7)]), 2 * 35);
        assert_eq!(of(&[multiplies(2, 50), multiplies(3, 70)]), 2 * 256);
        // The lookups of `GPOS` visit all the glyphs too.
        let gsub = with_lookups(minimal(), &[multiplies(2, 5), swaps()], &[0, 1]);
        let gpos = be(&[1, 0, 10, 12, 14, 0, 0, 1, 4, 1, 0, 0]);
        assert_eq!(work_per_glyph(&with_table(gsub, b"GPOS", &gpos), 0), 3 * 5);
        // A sequence of no glyphs deletes one.
        assert_eq!(of(&[multiplies(2, 0), swaps()]), 2);
    }

    #[test]
    fn a_rule_costs_the_lookups_it_applies() {
        // The rule itself and four swaps, and the swap applied on its own.
        assert_eq!(of(&[swaps(), swaps_again(0, 4)]), 1 + 5);
        // Each application adds the glyphs it makes: 1 + 3 x 4.
        assert_eq!(of(&[multiplies(3, 5), swaps_again(0, 3)]), (1 + 4) * 5 * 13);
        // Rules that lead to each other, and a chain of more of them than are followed.
        assert_eq!(of(&[swaps_again(1, 1), swaps_again(0, 1)]), MOST);
        let mut chain: Vec<_> = (1..=20).map(|next| swaps_again(next, 1)).collect();
        chain.push(swaps());
        assert_eq!(of(&chain), MOST);
        // A rule of a lookup the table does not have costs its own visit and that one.
        assert_eq!(of(&[swaps_again(9, 1)]), 2);
    }

    #[test]
    fn a_lookup_counts_for_each_feature_that_has_it() {
        // Two lookups, the first of the features `calt`, `ccmp` (twice) and `liga`, the
        // second of `liga`.
        let mut gsub = be(&[1, 0, 10, 12, 0, 0, 4]);
        for (tag, feature) in [(b"calt", 26), (b"ccmp", 26), (b"ccmp", 26), (b"liga", 32)] {
            gsub.extend(tag);
            gsub.extend(be(&[feature]));
        }
        gsub.extend(be(&[0, 1, 0]));
        gsub.extend(be(&[0, 2, 0, 1]));
        let list = u16::try_from(gsub.len()).expect("small");
        gsub[8..10].copy_from_slice(&list.to_be_bytes());
        let (first, second) = (multiplies(2, 2), swaps());
        let at = u16::try_from(first.len()).expect("small");
        gsub.extend(be(&[2, 6, 6 + at]));
        gsub.extend(first);
        gsub.extend(second);
        assert_eq!(
            work_per_glyph(&with_table(minimal(), b"GSUB", &gsub), 0),
            (3 + 1) * 8
        );
    }

    #[test]
    fn contexts_of_every_kind_lead_to_their_lookups() {
        // Each kind of context as lookup 1, whose rule applies lookup 0 (which makes five
        // glyphs) twice, so 9 glyphs and three visits.
        let rule = |lists: &[u16]| -> Vec<u16> {
            let mut rule = lists.to_vec();
            rule.extend([0, 0, 0, 0]);
            rule
        };
        // The rules follow the lookup's 8 bytes, the subtable and its one rule set.
        let by_sets = |kind: u16, format: u16, fields: &[u16], rule: Vec<u16>| {
            let set = 2 * (2 + u16::try_from(fields.len()).expect("few") + 3);
            let mut lookup = vec![kind, 0, 1, 8, format];
            lookup.extend(fields);
            // Two sets, the first of none.
            lookup.extend([2, 0, set]);
            lookup.push(0);
            lookup.extend([1, 4]);
            lookup.extend(rule);
            be(&lookup)
        };
        // What the rule may try comes on top.
        let made = |tried: u64| 5 * 9 * (1 + 3 + tried);
        let of = |context: Vec<u8>| of(&[multiplies(3, 5), context]);
        // Two glyphs taken, two records.
        assert_eq!(of(by_sets(5, 1, &[0], rule(&[2, 2, 3]))), made(0));
        assert_eq!(of(by_sets(5, 2, &[0, 0], rule(&[2, 2, 3]))), made(0));
        // Three glyphs before, three taken, of which two are listed, three after, two records.
        let chained = [3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 2];
        assert_eq!(of(by_sets(6, 1, &[0], rule(&chained))), made(1));
        // By classes; without those of the glyphs taken, all are of class 0, of no rules.
        assert_eq!(of(by_sets(6, 2, &[0, 0, 2, 0], rule(&chained))), made(1));
        assert_eq!(of(by_sets(6, 2, &[0, 0, 0, 0], rule(&chained))), made(0));
        // By coverages: the subtable is the rule, which lists all the glyphs it takes.
        let whole = |kind: u16, lists: &[u16]| {
            let mut lookup = vec![kind, 0, 1, 8, 3];
            lookup.extend(rule(lists));
            be(&lookup)
        };
        let chained = [3, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 2];
        assert_eq!(of(whole(5, &[3, 2, 0, 0, 0])), made(1));
        assert_eq!(of(whole(6, &chained)), made(3));
        // Through an extension.
        let mut extension = be(&[7, 0, 1, 8, 1, 6, 0, 8]);
        extension.extend(&whole(6, &chained)[8..]);
        assert_eq!(of(extension), made(3));
        // In `GPOS`, whose lookups make no glyphs, but cost their visits.
        let gpos = |lookup: Vec<u8>| {
            let mut table = be(&[1, 0, 10, 12, 14, 0, 0, 2, 6, 6]);
            table.extend(lookup);
            work_per_glyph(&with_table(minimal(), b"GPOS", &table), 0)
        };
        assert_eq!(gpos(be(&[1, 0, 0])), 2);
        // Both lookups are the one context, whose rule leads to itself.
        assert_eq!(gpos(whole(7, &[2, 2, 0, 0])), MOST);
        assert_eq!(gpos(whole(8, &chained)), MOST);
    }

    #[test]
    fn a_table_that_shares_its_rules_is_read_no_further_than_the_limit() {
        // 30,000 rules share one of 1,000 records: 30 million.
        let mut lookup = be(&[5, 0, 1, 8, 1, 8, 1, 8, 30_000]);
        lookup.extend(be(&vec![60_002; 30_000]));
        lookup.extend(be(&[1, 1_000]));
        lookup.extend(be(&[0, 1].repeat(1_000)));
        assert_eq!(of(&[lookup.clone()]), MOST);
        // Ten of them are read: each applies a lookup the table does not have 1,000 times.
        lookup[16..18].copy_from_slice(&10_u16.to_be_bytes());
        // Trying them takes ten steps, one visit.
        assert_eq!(of(&[lookup]), 1_002);
    }

    #[test]
    fn what_a_lookup_tries_counts_at_the_glyphs_that_have_it() {
        // Issue #1034. Glyph 3 has 100 rules of two glyphs, a step each and one for the
        // other glyph: 200 steps, 25 visits. Glyph 4 has none, 5 ten.
        let sets = [Some(100), None, Some(10)];
        let contexts = by_sets(1, &[1, 3, 3, 4, 5], &[], &sets, &[2, 0, 9]);
        assert_eq!(
            at_each(&[lookup(5, std::slice::from_ref(&contexts))]),
            [1, 26, 1, 1 + 2]
        );
        // The same through an extension, and in `GPOS`.
        let mut extension = be(&[1, 5, 0, 8]);
        extension.extend(&contexts);
        assert_eq!(at_each(&[lookup(7, &[extension])]), [1, 26, 1, 3]);
        let gpos = lookup(7, &[contexts]);
        let data = crate::testing::with_layout(minimal(), (b"GPOS", b"kern"), &[gpos], &[0]);
        let costs = costs(&data, 0);
        // To find it out takes a visit for each glyph too.
        let start = |visits, finding, most| Start {
            visits,
            finding,
            most,
        };
        let glyphs = [3, 3, 2].into_iter();
        assert_eq!(costs.start(false, 0, glyphs), start(26 + 26 + 1, 3, 26));
        assert_eq!((costs.most(false, 0), costs.per_glyph), (26, 26));
        // A lookup the table does not have, and one of the other table.
        assert_eq!(costs.start(false, 1, [3, 3].into_iter()), start(2, 0, 1));
        assert_eq!((costs.most(false, 1), costs.most(true, 0)), (1, 1));
        // One that costs the same at every glyph is not looked up for each.
        let same = costs_of(&[swaps()]);
        assert_eq!(same.start(true, 0, [3, 3].into_iter()), start(2, 0, 1));
        // A coverage of ranges gives each glyph its place: 3 is the second, 5 the fourth.
        let sets = [Some(20), Some(40), Some(60), Some(80)];
        let ranges = by_sets(1, &[2, 2, 2, 3, 0, 4, 5, 2], &[], &sets, &[2, 0, 9]);
        assert_eq!(at_each(&[lookup(5, &[ranges])]), [6, 11, 16, 21]);
    }

    #[test]
    fn the_bound_that_is_quicker_to_read_adds_up_all_glyphs() {
        // Two subtables of a lookup, each with 100 rules of two steps for a glyph of its own.
        let rules = |glyph| by_sets(1, &[1, 1, glyph], &[], &[Some(100)], &[2, 0, 9]);
        let data = with_lookups(minimal(), &[lookup(5, &[rules(3), rules(5)])], &[0]);
        assert_eq!(costs(&data, 0).per_glyph, 1 + 25);
        assert_eq!(most_per_glyph(&data, 0), 1 + 50);
    }

    #[test]
    fn rules_by_classes_count_at_the_glyphs_of_the_class() {
        // Glyphs 2 to 5, of classes 0, 1, 2 and none; class 1 has 100 rules, class 0 ten. A rule
        // takes a step, and one for each class it lists.
        let coverage = [1, 4, 2, 3, 4, 5];
        let sets = [Some(10), Some(100), None];
        for classes in [&[1_u16, 2, 3, 0, 1, 2][..], &[2, 2, 3, 3, 1, 4, 4, 2]] {
            let plain = by_sets(2, &coverage, &[classes], &sets, &[2, 0, 9]);
            assert_eq!(at_each(&[lookup(5, &[plain])]), [3, 26, 1, 3]);
            // One glyph before, one more taken, one after: 4 steps.
            let rule = [1, 9, 2, 9, 1, 9, 0];
            let chained = by_sets(2, &coverage, &[&[], classes, &[]], &sets, &rule);
            assert_eq!(at_each(&[lookup(6, &[chained])]), [6, 51, 1, 6]);
        }
        // Without a class definition all four are of class 0.
        let mut plain = by_sets(2, &coverage, &[&[]], &sets, &[2, 0, 9]);
        plain[4..6].fill(0);
        assert_eq!(at_each(&[lookup(5, &[plain])]), [3; 4]);
        // A coverage that gives the four glyphs as one range.
        let range = by_sets(
            2,
            &[2, 1, 2, 5, 0],
            &[&[1, 2, 3, 0, 1, 2]],
            &sets,
            &[2, 0, 9],
        );
        assert_eq!(at_each(&[lookup(5, &[range])]), [3, 26, 1, 3]);
        // By glyphs, each takes one step: 4 steps.
        let rule = [1, 9, 2, 9, 1, 9, 0];
        let chained = by_sets(1, &[1, 1, 3], &[], &[Some(100)], &rule);
        assert_eq!(at_each(&[lookup(6, &[chained])]), [1, 51, 1, 1]);
    }

    #[test]
    fn a_class_among_many_ranges_takes_more_steps_to_find() {
        let ranges = |count: u16| -> Vec<u16> {
            let ranges = (0..count).flat_map(|i| [10 + 2 * i, 10 + 2 * i, 1]);
            [2, count].into_iter().chain(ranges).collect()
        };
        let steps = |count| class_steps(&be(&ranges(count)), 0);
        assert_eq!(
            [0, 1, 7, 8, 100, 1_500, 5_000].map(steps),
            [1, 1, 1, 2, 3, 5, 6]
        );
        // A list of classes is not searched, and what is no class definition is not either.
        assert_eq!(class_steps(&be(&[1, 0, 5_000]), 0), 1);
        assert_eq!(class_steps(&[], 0), 1);
        // 100 rules of one glyph before, one more taken and one after, whose class definitions
        // have so many ranges that the search takes 5, 2 and 4 steps: 12 with the rule.
        let (before, taken, after) = (ranges(1_024), ranges(16), ranges(256));
        let parts: [&[u16]; 3] = [&before, &taken, &after];
        let rule = [1, 9, 2, 9, 1, 9, 0];
        let chained = by_sets(2, &[1, 1, 3], &parts, &[Some(100)], &rule);
        assert_eq!(at_each(&[lookup(6, &[chained])]), [1, 151, 1, 1]);
        // A context that is not chained has the one: here of 5 steps, 6 with the rule.
        let plain = by_sets(2, &[1, 1, 3], &[&before], &[Some(100)], &[2, 0, 9]);
        assert_eq!(at_each(&[lookup(5, &[plain])]), [1, 76, 1, 1]);
    }

    #[test]
    fn a_class_definition_gives_the_class_of_each_glyph() {
        let classes = |table: &[u16], glyphs: &[u16]| -> Vec<u16> {
            let table = be(table);
            glyphs
                .iter()
                .map(|&glyph| class_of(&table, 0, glyph))
                .collect()
        };
        let list = [1, 10, 3, 7, 8, 9, 99];
        assert_eq!(classes(&list, &[9, 10, 11, 12, 13]), [0, 7, 8, 9, 0]);
        let ranges = [2, 3, 10, 12, 7, 14, 14, 8, 20, 30, 9];
        let glyphs = [9, 10, 12, 13, 14, 15, 20, 25, 30, 31];
        assert_eq!(classes(&ranges, &glyphs), [0, 7, 7, 0, 8, 0, 9, 9, 9, 0]);
        // No ranges, a form that is none, and one cut short.
        assert_eq!(classes(&[2, 0], &[0, 5]), [0, 0]);
        assert_eq!(classes(&[5, 1, 0, 9, 3], &[5]), [0]);
        assert_eq!(classes(&[1, 10, 3, 7], &[10, 11]), [7, 0]);
    }

    #[test]
    fn ligatures_and_coverages_count_too() {
        // 100 ligatures of glyph 3 and three more glyphs: a step for each glyph.
        let ligatures = by_sets(1, &[1, 1, 3], &[], &[Some(100)], &[4, 4, 9, 9, 9]);
        assert_eq!(at_each(&[lookup(4, &[ligatures])]), [1, 51, 1, 1]);
        // A context by coverages is one rule, of three steps for each: here of 40 glyphs
        // that share the coverage of glyph 3.
        let shared = |fields: &[u16], count: usize| {
            let coverage = u16::try_from(2 * (fields.len() + count + 2)).expect("small");
            (vec![coverage; count], coverage)
        };
        let (glyphs, _) = shared(&[3, 40, 0], 38);
        let mut plain = vec![3, 40, 0];
        plain.extend(&glyphs);
        plain.extend([glyphs[0]; 2]);
        plain.extend([1, 1, 3]);
        // The coverage is after the 43 fields.
        for offset in &mut plain[3..43] {
            *offset = 2 * 43;
        }
        assert_eq!(at_each(&[lookup(5, &[be(&plain)])]), [1, 16, 1, 1]);
        // 20 glyphs before, one taken, 19 after: the first coverage is the one taken.
        let mut chained = vec![3, 20];
        chained.extend([2 * 48; 20]);
        chained.extend([1, 2 * 45, 19]);
        chained.extend([2 * 48; 19]);
        chained.push(0);
        chained.extend([1, 1, 4, 1, 1, 3]);
        assert_eq!(chained.len(), 45 + 6);
        assert_eq!(at_each(&[lookup(6, &[be(&chained)])]), [1, 1, 16, 1]);
        // The substitution that goes backwards: the glyph's coverage, 20 before, 20 after.
        let mut backwards = vec![1, 2 * 45, 20];
        backwards.extend([2 * 48; 20]);
        backwards.push(20);
        backwards.extend([2 * 48; 20]);
        backwards.push(0);
        backwards.extend([1, 1, 4, 1, 1, 3]);
        assert_eq!(backwards.len(), 45 + 6);
        assert_eq!(at_each(&[lookup(8, &[be(&backwards)])]), [1, 1, 16, 1]);
    }

    #[test]
    fn the_subtables_of_a_lookup_count_together() {
        let rules =
            |coverage: &[u16], count: u16| by_sets(1, coverage, &[], &[Some(count)], &[2, 0, 9]);
        // Glyph 3 is in both, 4 in the second, whose one set is that of its first glyph.
        let both = [rules(&[1, 1, 3], 100), rules(&[1, 2, 3, 4], 20)];
        assert_eq!(at_each(&[lookup(5, &both)]), [1, 31, 1, 1]);
        // The subtables after the first are two steps each, at every glyph: 40 of them here.
        let mut many = vec![be(&[2, 6, 0, 1, 0]); 40];
        many.push(rules(&[1, 1, 3], 100));
        assert_eq!(at_each(&[lookup(5, &many)]), [11, 36, 11, 11]);
        // Few steps count at every glyph: 5 visits do not, 4 do.
        assert_eq!(
            at_each(&[lookup(5, &[rules(&[1, 1, 3], 20)])]),
            [1, 6, 1, 1]
        );
        assert_eq!(at_each(&[lookup(5, &[rules(&[1, 1, 3], 16)])]), [5; 4]);
    }

    #[test]
    fn what_nested_lookups_try_counts_where_a_rule_applies_them() {
        let rules = by_sets(1, &[1, 1, 3], &[], &[Some(100)], &[2, 0, 9]);
        // Two applications of it, besides the visit of the rule and its own.
        let lookups = [lookup(5, &[rules]), swaps_again(0, 2)];
        assert_eq!(of(&lookups), 26 + 1 + 2 * 26);
    }

    #[test]
    fn coverages_past_the_limit_count_at_every_glyph() {
        // 200 subtables share a coverage of 8,000 ranges: 1.6 million, and as many glyphs.
        let ranges = 8_000_u16;
        let mut coverage = vec![2, ranges];
        for range in 0..ranges {
            coverage.extend([3 + 2 * range, 3 + 2 * range, 0]);
        }
        let shared = |subtable: Vec<u8>| {
            let mut shared = lookup(5, &vec![Vec::new(); 200]);
            let at = u16::try_from(shared.len()).expect("small");
            for offset in shared[6..].chunks_exact_mut(2) {
                offset.copy_from_slice(&at.to_be_bytes());
            }
            shared.extend(subtable);
            at_each(&[shared])
        };
        // 100 rules of two steps for its first glyph, then two coverages of three steps.
        let rules = by_sets(1, &coverage, &[], &[Some(100)], &[2, 0, 9]);
        let every = 1 + 2 * 199 / 8 + 200 * 200 / 8;
        assert_eq!(shared(rules), [every; 4]);
        let mut coverages = vec![3, 2, 0, 10, 10];
        coverages.extend(&coverage);
        let every = 1 + 2 * 199 / 8 + 200 * 6 / 8;
        assert_eq!(shared(be(&coverages)), [every; 4]);
    }

    #[test]
    fn a_range_of_glyphs_is_read_no_further_than_the_file_is_large() {
        // 100 rules for glyph 3, by classes: the only one of class 1 among as many glyphs as
        // `last` in one range, which takes six bytes however long it is.
        let costs_with = |last: u16| {
            let sets = [None, Some(100)];
            let rules = by_sets(2, &[2, 1, 0, last, 0], &[&[1, 3, 1, 1]], &sets, &[2, 0, 9]);
            at_each(&[lookup(5, &[rules])])
        };
        assert_eq!(costs_with(100), [1, 26, 1, 1]);
        assert_eq!(costs_with(65_534), [26; 4]);
        // To find a class among 1,000 ranges, 6 KB, takes five steps for each glyph.
        let ranges = (0..1_000).flat_map(|i| [3 + 2 * i, 3 + 2 * i, 1 + i.min(1)]);
        let classes: Vec<u16> = [2, 1_000].into_iter().chain(ranges).collect();
        let costs_with = |last: u16| {
            let sets = [None, Some(100)];
            let rules = by_sets(2, &[2, 1, 0, last, 0], &[&classes], &sets, &[2, 0, 9]);
            at_each(&[lookup(5, &[rules])])
        };
        assert_eq!(costs_with(2_000), [1, 76, 1, 1]);
        assert_eq!(costs_with(10_000), [76; 4]);
    }

    #[test]
    fn what_is_kept_of_a_file_is_bounded_by_its_size() {
        // 400 lookups are one, whose costs change from each of 2,000 glyphs to the next:
        // 800,000 changes, 12 MB.
        let classes: Vec<u16> = [1, 0, 2_000]
            .into_iter()
            .chain([1, 2].repeat(1_000))
            .collect();
        let rule: Vec<u16> = [40, 0].into_iter().chain([2; 39]).collect();
        let sets = [None, Some(1), Some(2)];
        let shared = by_sets(2, &[2, 1, 0, 1_999, 0], &[&classes], &sets, &rule);
        // Lookups of no bytes start where the last one does. `GPOS` has the same ones.
        let same = |kind| {
            let mut lookups = vec![Vec::new(); 399];
            lookups.push(lookup(kind, std::slice::from_ref(&shared)));
            lookups
        };
        let data = with_lookups(minimal(), &same(5), &[0]);
        let data = crate::testing::with_layout(data, (b"GPOS", b"kern"), &same(7), &[0]);
        let costs = costs(&data, 0);
        let kept: usize = costs
            .substituting
            .iter()
            .chain(&costs.positioning)
            .map(|visit| visit.more.len())
            .sum();
        assert!(kept > 1_000, "{kept}");
        assert!(
            kept <= data.len() / BYTES_PER_CHANGE + READING_FLOOR,
            "{kept}"
        );
        // Those past the limit cost as much at every glyph as at the costliest.
        let most = costs.most(true, 0);
        assert!(most > 1 && costs.substituting.iter().all(|visit| visit.most >= most));
    }

    #[test]
    fn a_lookup_list_has_no_more_lookups_than_its_table_has_room_for() {
        let mut data = with_lookups(minimal(), &[swaps()], &[0]);
        let at = data
            .windows(4)
            .rposition(|at| at == be(&[1, 4]))
            .expect("the lookup list");
        data[at..at + 2].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(costs(&data, 0).substituting.len() < 100);
    }

    #[test]
    fn an_aat_table_that_inserts_glyphs_counts_as_the_most() {
        // One chain of one subtable of its header alone.
        let morx = |kind: u16| {
            let mut table = be(&[2, 0, 0, 1, 0, 1, 0, 28, 0, 0, 0, 1]);
            table.extend(be(&[0, 12, 0, kind, 0, 0]));
            work_per_glyph(&with_table(minimal(), b"morx", &table), 0)
        };
        assert_eq!((morx(4), morx(5)), (0, MOST));
        let mort = |kind: u16| {
            let mut table = be(&[1, 0, 0, 1, 0, 1, 0, 20, 0, 0]);
            table.extend(be(&[8, kind, 0, 0]));
            work_per_glyph(&with_table(minimal(), b"mort", &table), 0)
        };
        // The kind is in the low three bits; the others are of no use.
        assert_eq!((mort(4), mort(5), mort(0x25)), (0, MOST, MOST));
    }
}
