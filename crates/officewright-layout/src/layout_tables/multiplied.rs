//! How much work one glyph can cause HarfRust when a font turns it into many, has a rule
//! apply other lookups to it again and again (#405), or has a lookup try thousands of rules
//! that do not match (#1034), read from the tables before the face is used.
//!
//! HarfRust's result shows none of it: glyphs can be joined into one again before it ends,
//! and a rule that does not match leaves nothing. The shaper can count such work as it goes,
//! but that costs time for every lookup and substitution, so it does so only for a face of
//! many lookups and one this module finds. What it finds is an upper bound, not what a text
//! takes: a face past the shaper's limit is watched, never refused for it.

use std::collections::HashMap;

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
/// table (Noto Sans Grantha) and 95,008 in all (Gulzar; 992 files, 2026-12-28).
const STEPS_PER_BYTE: u64 = 4;
const MAX_STEPS: u64 = 1 << 20;

/// The bytes of a face's file for each byte that [`Costs`] keeps of it at most, with
/// [`KEPT_FLOOR`] on top, since they may be kept as long as the layout: an entry of a lookup
/// list takes two bytes, and all may name the same lookup. Past it, a lookup counts at every
/// glyph as at its costliest. The real fonts measured need at most a byte for 16, and 25 KB
/// in all (Noto Sans Soyombo, Harmattan; 992 files, 2026-12-28).
const BYTES_PER_KEPT: usize = 4;

/// The bytes that may be kept of any face besides.
const KEPT_FLOOR: usize = 1 << 14;

/// The steps that the tables of a small file may take besides.
const READING_FLOOR: u64 = 1 << 10;

/// How deep a rule may lead to lookups whose rules lead to others; deeper counts as
/// [`MOST`].
const MAX_DEPTH: usize = 8;

/// How many steps count as a lookup's visit of a glyph. A step is a rule or ligature HarfRust
/// looks at, a glyph it compares, or two times that a search among the glyphs or ranges of a
/// table halves them ([`search_steps`]).
const STEPS_PER_VISIT: u64 = 8;

/// The steps of the most work this module counts.
const MOST_STEPS: u64 = MOST * STEPS_PER_VISIT;

/// The steps of a visit that tries nothing, besides those of its subtables.
const VISIT_STEPS: u64 = 2;

/// The fewest steps of a glyph that a rule gives by a coverage, which HarfRust searches.
const COVERAGE_STEPS: u64 = 3;

/// The most steps of a search: of one among 65,535.
const MOST_SEARCH_STEPS: u64 = 8;

/// The flag of a lookup that takes no notice of the marks outside a set of `GDEF`.
const MARK_FILTERING: u16 = 0x10;

/// The glyphs of a mark glyph set, from its first to its last, up to which HarfRust keeps a
/// bit for each and searches for none (`MARK_GLYPH_SET_PAGE_BITS` in harfrust 0.16.0).
const MARK_PAGE: u16 = 512;

/// The most visits that a lookup's tries at its costliest glyph may take for them to count at
/// every glyph: telling the glyphs apart takes longer than they do.
const SAME_FOR_ALL: u64 = 4;

/// What the lookups of a face can take.
#[derive(Debug, Default)]
pub(crate) struct Costs {
    /// The visits of a glyph by lookups that one glyph of a text may cause at most.
    pub(crate) per_glyph: u64,
    /// The lookups of `GSUB`, and of `GPOS`.
    substituting: Kept,
    positioning: Kept,
}

/// What the visits of a table's lookups cost.
#[derive(Debug, Default)]
struct Kept {
    /// Those of the lookups that cost more than the others, in the order of the lookup list.
    visits: Vec<(u16, Visit)>,
    /// What any other costs besides one visit.
    besides: u32,
}

impl Kept {
    /// What lookup `index` costs, if it is one of those that cost more.
    fn get(&self, index: usize) -> Option<&Visit> {
        let index = u16::try_from(index).ok()?;
        let place = self
            .visits
            .binary_search_by_key(&index, |&(index, _)| index);
        self.visits.get(place.ok()?).map(|(_, visit)| visit)
    }

    /// What any other lookup costs.
    fn other(&self) -> u64 {
        1 + u64::from(self.besides)
    }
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
    any: u32,
    /// What it costs where it costs most.
    most: u32,
    /// What it costs where it does not cost as much as at any: from each of these glyphs to
    /// the next. Few glyphs of a real font have many rules, but those can have thousands.
    from: Box<[(u32, u32)]>,
}

impl Visit {
    /// A visit that takes `steps` at every glyph.
    fn same(steps: u64) -> Self {
        let any = visits_of(steps);
        Self {
            any,
            most: any,
            from: Box::default(),
        }
    }

    /// What it costs at `glyph`.
    fn at(&self, glyph: u32) -> u64 {
        let next = self.from.partition_point(|&(from, _)| from <= glyph);
        let last = next.checked_sub(1).and_then(|last| self.from.get(last));
        u64::from(last.map_or(self.any, |&(_, visits)| visits))
    }

    /// The bytes it takes to keep it.
    fn size(&self) -> usize {
        size_of::<(u16, Self)>() + size_of_val::<[(u32, u32)]>(&self.from)
    }
}

/// What a visit costs that takes `steps` besides [`VISIT_STEPS`].
fn visits_of(steps: u64) -> u32 {
    let visits = steps
        .saturating_add(VISIT_STEPS)
        .div_ceil(STEPS_PER_VISIT)
        .min(MOST);
    u32::try_from(visits).unwrap_or(u32::MAX)
}

impl Costs {
    fn table(&self, substituting: bool) -> &Kept {
        if substituting {
            &self.substituting
        } else {
            &self.positioning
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
        let most = self.most(substituting, index);
        let visit = self.table(substituting).get(index);
        let Some(visit) = visit.filter(|visit| !visit.from.is_empty()) else {
            return Start {
                visits: count.saturating_mul(most),
                finding: 0,
                most,
            };
        };
        Start {
            visits: glyphs.fold(0, |all: u64, glyph| all.saturating_add(visit.at(glyph))),
            finding: count,
            most,
        }
    }

    /// What a visit of that lookup costs at the glyph where it costs most.
    pub(crate) fn most(&self, substituting: bool, index: usize) -> u64 {
        let table = self.table(substituting);
        table
            .get(index)
            .map_or(table.other(), |visit| u64::from(visit.most))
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
    let gdef = find(data, directory, b"GDEF").unwrap_or_default();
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
                let mut lookups = Lookups::new(table, tag == b"GSUB", gdef, left);
                lookups.by_glyph = by_glyph;
                let reach = lookups.all();
                left = lookups.left;
                let kept = lookups.kept();
                glyphs = reach.glyphs.max(glyphs);
                work = reach.work.saturating_add(work);
                if tag == b"GSUB" {
                    costs.substituting = kept;
                } else {
                    costs.positioning = kept;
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

/// The table `tag` of the face whose table directory is at `directory`.
fn find<'a>(data: &'a [u8], directory: usize, tag: &[u8; 4]) -> Option<&'a [u8]> {
    let tables = u16_at(data, directory.saturating_add(4))?;
    let records = directory.saturating_add(12);
    let record = (0..usize::from(tables))
        .map(|i| records.saturating_add(16 * i))
        .find(|&record| data.get(record..record.saturating_add(4)) == Some(tag))?;
    let from = usize::try_from(u32_at(data, record.saturating_add(8))?).ok()?;
    let length = usize::try_from(u32_at(data, record.saturating_add(12))?).ok()?;
    data.get(from..from.checked_add(length)?.min(data.len()))
}

/// The steps a subtable takes at a glyph of its first coverage when nothing matches.
#[derive(Default)]
struct Tries {
    /// As many at each.
    each: u64,
    /// More, for the set of rules or ligatures the glyph has.
    own: Own,
}

#[derive(Default)]
enum Own {
    #[default]
    None,
    /// By the place of the glyph in the coverage.
    ByPlace(Vec<u64>),
    /// By the class of the glyph, in the class definition at this place.
    ByClass(Vec<u64>, usize),
}

impl Tries {
    /// As many as `each` at each glyph.
    fn same(each: u64) -> Self {
        Self {
            each,
            own: Own::None,
        }
    }

    /// The steps at the glyph with the most.
    fn most(&self) -> u64 {
        let own = match &self.own {
            Own::None => None,
            Own::ByPlace(sets) | Own::ByClass(sets, _) => sets.iter().copied().max(),
        };
        self.each.saturating_add(own.unwrap_or(0))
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

/// The steps of a search for a glyph among `entries` glyphs or ranges: one for each two times
/// that it halves them.
fn search_steps(entries: u16) -> u64 {
    let halvings = entries.checked_ilog2().map_or(0, |halvings| halvings + 1);
    u64::from(halvings / 2).max(1)
}

/// The steps of a search in the coverage at `at` of `table`.
fn coverage_steps(table: &[u8], at: usize) -> u64 {
    search_steps(u16_at(table, at.saturating_add(2)).unwrap_or(0))
}

/// The steps it takes to find the class of a glyph in the class definition at `at` of `table`,
/// for each glyph a rule gives by a class. HarfRust remembers the classes of some glyphs, but
/// not of those before the ones a rule takes, nor in every subtable, nor each class
/// (`SyllableSlot`, `MAX_CACHED_SUBTABLES` and `MappingCache` in harfrust 0.16.0), so all
/// count as searched for.
fn class_steps(table: &[u8], at: usize) -> u64 {
    match u16_at(table, at) {
        Some(2) => coverage_steps(table, at),
        _ => 1,
    }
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
    /// The bytes its [`Costs`] may still keep.
    bytes: usize,
}

impl Reading {
    /// For a file of `bytes` bytes.
    fn of(bytes: usize) -> Self {
        let steps = u64::try_from(bytes)
            .unwrap_or(u64::MAX)
            .saturating_mul(STEPS_PER_BYTE)
            .saturating_add(READING_FLOOR);
        Self {
            steps: steps.min(MAX_STEPS),
            bytes: (bytes / BYTES_PER_KEPT).saturating_add(KEPT_FLOOR),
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
    visits: Kept,
    /// Whether they are kept, and glyphs told apart in them.
    by_glyph: bool,
    /// The `GDEF` table, whose mark glyph sets lookups name.
    gdef: &'a [u8],
    /// The steps of a search in each of those sets that a lookup named so far.
    mark_sets: HashMap<u16, u64>,
    left: Reading,
}

impl<'a> Lookups<'a> {
    fn new(table: &'a [u8], gsub: bool, gdef: &'a [u8], left: Reading) -> Self {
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
            visits: Kept::default(),
            by_glyph: true,
            gdef,
            mark_sets: HashMap::new(),
            left,
        }
    }

    /// Keeps what lookup `index` costs, as far as there is room for it.
    fn keep(&mut self, index: u16, mut visit: Visit) {
        if !self.by_glyph || visit.most <= 1 {
            return;
        }
        if visit.size() > self.left.bytes {
            visit.from = Box::default();
            visit.any = visit.most;
        }
        match self.left.bytes.checked_sub(visit.size()) {
            Some(left) => {
                self.left.bytes = left;
                self.visits.visits.push((index, visit));
            }
            None => self.visits.besides = self.visits.besides.max(visit.most - 1),
        }
    }

    /// What the lookups cost, once all are worked out.
    fn kept(self) -> Kept {
        let mut kept = self.visits;
        kept.visits.sort_unstable_by_key(|&(index, _)| index);
        kept.visits.shrink_to_fit();
        kept
    }

    /// The steps it takes HarfRust, for each glyph, to see whether the lookup at `lookup`
    /// takes notice of it, besides those of a comparison: a search in its set of marks, unless
    /// the set lies in a page of glyphs.
    fn filter_steps(&mut self, lookup: usize) -> u64 {
        let field = |at: usize| u16_at(self.counter.table, lookup.saturating_add(at)).unwrap_or(0);
        if field(2) & MARK_FILTERING == 0 {
            return 0;
        }
        let set = field(6 + 2 * usize::from(field(4)));
        if let Some(&steps) = self.mark_sets.get(&set) {
            return steps;
        }
        let steps = self.mark_set_steps(set);
        self.mark_sets.insert(set, steps);
        steps
    }

    /// The steps of a search in the mark glyph set `set`.
    fn mark_set_steps(&mut self, set: u16) -> u64 {
        let gdef = self.gdef;
        // From version 1.2 on: a format, a count and an offset of 32 bits for each set.
        let sets = usize::from(u16_at(gdef, 12).unwrap_or(0));
        let offset = u32_at(gdef, sets.saturating_add(4 + 4 * usize::from(set)));
        let Some(at) = offset.and_then(|offset| sets.checked_add(usize::try_from(offset).ok()?))
        else {
            return 0;
        };
        let count = u16_at(gdef, at.saturating_add(2)).unwrap_or(0);
        let searched = search_steps(count);
        let glyphs = u16_at(gdef, at) == Some(1);
        if count == 0 || count > MARK_PAGE || !self.steps(u64::from(count)) {
            return searched;
        }
        let entry = |i: u16, bytes: usize| {
            let size = if glyphs { 2 } else { 6 };
            u16_at(gdef, at.saturating_add(4 + size * usize::from(i) + bytes))
        };
        let Some(first) = entry(0, 0) else {
            return searched;
        };
        let last = if glyphs { 0 } else { 2 };
        let near =
            |glyph: Option<u16>| glyph.is_some_and(|glyph| glyph.wrapping_sub(first) < MARK_PAGE);
        if (0..count).all(|i| near(entry(i, 0)) && near(entry(i, last))) {
            0
        } else {
            searched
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
        let mut reach = Reach::ONE;
        let mut tried = Vec::new();
        // At any glyph: whether the lookup takes notice of it, and each subtable has it.
        let mut steps = 0_u64;
        if let Some(lookup) = self.counter.offset(self.list, 2 + 2 * usize::from(index)) {
            let kind = u16_at(self.counter.table, lookup).unwrap_or(0);
            let filter = self.filter_steps(lookup);
            steps += filter;
            for subtable in self.counter.offsets(lookup, 4, 6) {
                if !self.step() {
                    self.keep(index, Visit::same(MOST_STEPS));
                    return Reach::MOST;
                }
                let (one, tries) = self.subtable(kind, subtable, filter, depth);
                reach = reach.max(one);
                let coverage = self.counter.first_coverage(kind, subtable, false);
                let search = coverage.map_or(1, |at| coverage_steps(self.counter.table, at));
                steps += 1 + search;
                if let Some(coverage) = coverage.filter(|_| tries.most() > 0) {
                    tried.push((coverage, tries));
                }
            }
        }
        let visit = self.visit(steps, &tried);
        let most = u64::from(visit.most);
        self.keep(index, visit);
        reach.work = reach.work.saturating_add(most - 1).min(MOST);
        if let Some(known) = self.known.get_mut(usize::from(index)) {
            *known = Some(reach);
        }
        reach
    }

    /// What the visit of a lookup costs that takes `any` steps at every glyph and tries
    /// `tried`: subtables, each given by where its first coverage is and what it tries at a
    /// glyph of it. The most each can take counts at every glyph where their coverages are
    /// more than this module reads.
    fn visit(&mut self, any: u64, tried: &[(usize, Tries)]) -> Visit {
        let all = tried
            .iter()
            .fold(0_u64, |all, (_, tries)| all.saturating_add(tries.most()));
        let all = any.saturating_add(all).min(MOST_STEPS);
        let least = visits_of(any);
        if !self.by_glyph || u64::from(visits_of(all).saturating_sub(least)) <= SAME_FOR_ALL {
            return Visit::same(all);
        }
        let table = self.counter.table;
        // Where a subtable's steps begin to count, and where they no longer do.
        let mut changes: Vec<(u32, i64)> = Vec::new();
        let mut count = |first: u32, last: u32, steps: u64| {
            let steps = i64::try_from(steps.min(MOST_STEPS)).unwrap_or(i64::MAX);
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
                    return Visit::same(all);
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
                let search = match &tries.own {
                    Own::None => {
                        count(u32::from(first), u32::from(last), tries.each);
                        continue;
                    }
                    Own::ByPlace(_) => 1,
                    Own::ByClass(_, classes) => class_steps(table, *classes),
                };
                for glyph in first..=last {
                    if !self.steps(search) {
                        return Visit::same(all);
                    }
                    let own = match &tries.own {
                        Own::None => None,
                        Own::ByPlace(sets) => {
                            sets.get(usize::from(place) + usize::from(glyph - first))
                        }
                        Own::ByClass(sets, classes) => {
                            sets.get(usize::from(class_of(table, *classes, glyph)))
                        }
                    };
                    let steps = tries.each.saturating_add(own.copied().unwrap_or(0));
                    count(u32::from(glyph), u32::from(glyph), steps);
                }
            }
        }
        changes.sort_unstable();
        let mut from: Vec<(u32, u32)> = Vec::new();
        let mut now = 0_i64;
        let mut changes = changes.into_iter().peekable();
        while let Some((glyph, change)) = changes.next() {
            now = now.saturating_add(change);
            // All that change at one glyph make one entry, and none where they even out.
            if changes.peek().is_some_and(|&(next, _)| next == glyph) {
                continue;
            }
            let visits = visits_of(any.saturating_add(u64::try_from(now).unwrap_or(0)));
            if from.last().map_or(least, |&(_, visits)| visits) != visits {
                from.push((glyph, visits));
            }
        }
        let most = from.iter().map(|&(_, visits)| visits).fold(least, u32::max);
        if u64::from(most - least) <= SAME_FOR_ALL {
            from.clear();
        }
        Visit {
            any: if from.is_empty() { most } else { least },
            most,
            from: from.into_boxed_slice(),
        }
    }

    /// What the subtable at `at` of lookup type `kind` can make of one glyph, and what it
    /// tries.
    fn subtable(&mut self, kind: u16, at: usize, filter: u64, depth: usize) -> (Reach, Tries) {
        let table = self.counter.table;
        let extension = if self.counter.gsub { 7 } else { 9 };
        let (kind, at) = if kind == extension {
            let target = u16_at(table, at.saturating_add(2));
            let offset = u32_at(table, at.saturating_add(4))
                .and_then(|offset| at.checked_add(usize::try_from(offset).ok()?));
            match target.zip(offset) {
                Some(target) => target,
                None => return (Reach::ONE, Tries::default()),
            }
        } else {
            (kind, at)
        };
        // Where a context's count of rule sets and their offsets are, and whether its rules
        // look at the text around the glyphs they take; and the field of the class
        // definition of the glyphs they take, where they give glyphs by classes.
        let (sets, chained, classes) = match (self.counter.gsub, kind, u16_at(table, at)) {
            (true, 2, _) => return (self.sequences(at), Tries::default()),
            (true, 4, Some(1)) => return (Reach::ONE, self.ligatures(at, filter)),
            (true, 5, Some(1)) | (false, 7, Some(1)) => ((4, 6), false, None),
            (true, 5, Some(2)) | (false, 7, Some(2)) => ((6, 8), false, Some(4)),
            (true, 6, Some(1)) | (false, 8, Some(1)) => ((4, 6), true, None),
            (true, 6, Some(2)) | (false, 8, Some(2)) => ((10, 12), true, Some(6)),
            // Contexts by coverages: the subtable is the one rule.
            (true, 5, Some(3)) | (false, 7, Some(3)) => {
                let glyphs = u16_at(table, at.saturating_add(2)).unwrap_or(0);
                let records = at.saturating_add(4);
                let reach = self.records(records, 2 * usize::from(glyphs), depth);
                let steps = self.coverages(at, at.saturating_add(6), glyphs, filter);
                return (reach, Tries::same(steps));
            }
            (true, 6, Some(3)) | (false, 8, Some(3)) => {
                let (reach, glyphs) = self.chained_rule(at.saturating_add(2), 0, depth);
                let mut list = at.saturating_add(4);
                let mut steps = 0_u64;
                for glyphs in glyphs {
                    steps = steps.saturating_add(self.coverages(at, list, glyphs, filter));
                    list = list.saturating_add(2 + 2 * usize::from(glyphs));
                }
                return (reach, Tries::same(steps));
            }
            // The one that goes backwards: coverages before and after the glyph.
            (true, 8, Some(1)) => {
                let list = at.saturating_add(6);
                let before = u16_at(table, at.saturating_add(4)).unwrap_or(0);
                let after = list.saturating_add(2 * usize::from(before));
                let steps = self.coverages(at, list, before, filter);
                let glyphs = u16_at(table, after).unwrap_or(0);
                let after = self.coverages(at, after.saturating_add(2), glyphs, filter);
                return (Reach::ONE, Tries::same(steps.saturating_add(after)));
            }
            // Positioning by the glyph next to it, which is compared, then looked for: a pair
            // in the set of the first glyph, or by the classes of both; one that joins on in
            // the coverage of those that do; and what a mark goes on in a coverage of its own.
            (false, 2, Some(1)) => {
                return (Reach::ONE, Tries::same(1 + filter + MOST_SEARCH_STEPS));
            }
            (false, 2, Some(2)) => {
                let classes = self.class_steps(at, 8) + self.class_steps(at, 10);
                return (Reach::ONE, Tries::same(1 + filter + classes));
            }
            (false, 3, Some(1)) => return (Reach::ONE, self.neighbour(at, 2, filter)),
            (false, 4..=6, Some(1)) => return (Reach::ONE, self.neighbour(at, 4, filter)),
            _ => return (Reach::ONE, Tries::default()),
        };
        // The steps of each glyph a rule lists: before those it takes, of those, and after them.
        let each = match (classes, chained) {
            (None, _) => [1; 3],
            // A context that is not chained has the one class definition.
            (Some(field), false) => [self.class_steps(at, field); 3],
            (Some(field), true) => [field - 2, field, field + 2].map(|f| self.class_steps(at, f)),
        };
        // HarfRust finds the class of the glyph itself once for all rules.
        let own = classes.map_or(0, |_| each[1]);
        let each = each.map(|steps| steps + filter);
        let mut reach = Reach::ONE;
        let mut tries = Vec::new();
        for set in self.counter.offsets(at, sets.0, sets.1) {
            if !self.step() {
                return (Reach::MOST, Tries::same(MOST_STEPS));
            }
            let mut steps = 0_u64;
            // Offset 0: no rules for the glyph or class.
            if set == at {
                tries.push(0);
                continue;
            }
            for rule in self.counter.offsets(set, 0, 2) {
                if !self.step() {
                    return (Reach::MOST, Tries::same(MOST_STEPS));
                }
                let (one, glyphs) = if chained {
                    self.chained_rule(rule, 1, depth)
                } else {
                    // The first glyph is the one the set is for.
                    let glyphs = u16_at(table, rule).unwrap_or(0).saturating_sub(1);
                    let records = rule.saturating_add(2);
                    let reach = self.records(records, 2 * usize::from(glyphs), depth);
                    (reach, [0, glyphs, 0])
                };
                reach = reach.max(one);
                let compared = each.into_iter().zip(glyphs);
                let compared: u64 = compared.map(|(each, n)| each * u64::from(n)).sum();
                steps = steps.saturating_add(1 + compared);
            }
            tries.push(steps);
        }
        let own_tries = match classes.and_then(|field| self.counter.offset(at, field)) {
            // Null: every glyph is of class 0.
            Some(classes) if classes == at => {
                let steps = tries.first().copied().unwrap_or_default();
                return (reach, Tries::same(own + steps));
            }
            Some(classes) => Own::ByClass(tries, classes),
            None => Own::ByPlace(tries),
        };
        let tries = Tries {
            each: own,
            own: own_tries,
        };
        (reach, tries)
    }

    /// The steps of the glyphs a rule gives by `count` coverages, whose offsets from `at` are
    /// at `list`: each compared and searched for.
    fn coverages(&mut self, at: usize, list: usize, count: u16, filter: u64) -> u64 {
        let mut steps = 0_u64;
        for i in 0..usize::from(count) {
            if !self.step() {
                return MOST_STEPS;
            }
            let Some(coverage) = self
                .counter
                .offset(at, list.saturating_sub(at).saturating_add(2 * i))
            else {
                break;
            };
            let search = coverage_steps(self.counter.table, coverage).max(COVERAGE_STEPS);
            steps = steps.saturating_add(search + filter);
        }
        steps
    }

    /// What the positioning at `at` tries that looks for the glyph next to it in the coverage
    /// its field `field` leads to.
    fn neighbour(&self, at: usize, field: usize, filter: u64) -> Tries {
        let coverage = self.counter.offset(at, field);
        let search = coverage.map_or(1, |at| coverage_steps(self.counter.table, at));
        Tries::same(1 + filter + search)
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
    fn ligatures(&mut self, at: usize, filter: u64) -> Tries {
        let mut tries = Vec::new();
        for set in self.counter.offsets(at, 4, 6) {
            if !self.step() {
                return Tries::same(MOST_STEPS);
            }
            let mut steps = 0_u64;
            for ligature in self.counter.offsets(set, 0, 2) {
                if !self.step() {
                    return Tries::same(MOST_STEPS);
                }
                // The count holds the first glyph, in whose place the ligature counts.
                let glyphs = u16_at(self.counter.table, ligature.saturating_add(2)).unwrap_or(0);
                let joined = u64::from(glyphs.saturating_sub(1));
                steps = steps.saturating_add(1 + joined * (1 + filter));
            }
            tries.push(steps);
        }
        Tries {
            each: 0,
            own: Own::ByPlace(tries),
        }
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
    /// how many glyphs it lists: before those it takes, of them and after them. The count of
    /// the glyphs it takes counts `implied` that it does not list.
    fn chained_rule(&mut self, at: usize, implied: u16, depth: usize) -> (Reach, [u16; 3]) {
        let table = self.counter.table;
        let after = |at: usize, count: u16| at.saturating_add(2 + 2 * usize::from(count));
        let earlier = u16_at(table, at).unwrap_or(0);
        let input = after(at, earlier);
        let taken = u16_at(table, input).unwrap_or(0).saturating_sub(implied);
        let ahead = after(input, taken);
        let later = u16_at(table, ahead).unwrap_or(0);
        let reach = self.records(after(ahead, later), 0, depth);
        (reach, [earlier, taken, later])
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
        // Trying them takes ten steps, its visit four: two visits.
        assert_eq!(of(&[lookup]), 2 + 1_001);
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
        // takes a step, and one for each class it lists; the class of the glyph itself one.
        let coverage = [1, 4, 2, 3, 4, 5];
        let sets = [Some(10), Some(100), None];
        for classes in [&[1_u16, 2, 3, 0, 1, 2][..], &[2, 2, 3, 3, 1, 4, 4, 2]] {
            let plain = by_sets(2, &coverage, &[classes], &sets, &[2, 0, 9]);
            assert_eq!(at_each(&[lookup(5, &[plain])]), [4, 26, 1, 4]);
            // One glyph before, one more taken, one after: 4 steps.
            let rule = [1, 9, 2, 9, 1, 9, 0];
            let chained = by_sets(2, &coverage, &[&[], classes, &[]], &sets, &rule);
            assert_eq!(at_each(&[lookup(6, &[chained])]), [6, 51, 1, 6]);
        }
        // Without a class definition all four are of class 0.
        let mut plain = by_sets(2, &coverage, &[&[]], &sets, &[2, 0, 9]);
        plain[4..6].fill(0);
        assert_eq!(at_each(&[lookup(5, &[plain])]), [4; 4]);
        // A coverage that gives the four glyphs as one range.
        let range = by_sets(
            2,
            &[2, 1, 2, 5, 0],
            &[&[1, 2, 3, 0, 1, 2]],
            &sets,
            &[2, 0, 9],
        );
        assert_eq!(at_each(&[lookup(5, &[range])]), [4, 26, 1, 4]);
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
        // 100 rules of one glyph before, two more taken and four after, whose class
        // definitions have so many ranges that a search takes 5, 2 and 4 steps: 26 with the
        // rule, and once 2 for the class of the glyph itself.
        let (before, taken, after) = (ranges(1_024), ranges(16), ranges(256));
        let parts: [&[u16]; 3] = [&before, &taken, &after];
        let rule = [1, 9, 3, 9, 9, 4, 9, 9, 9, 9, 0];
        let chained = by_sets(2, &[1, 1, 3], &parts, &[Some(100)], &rule);
        assert_eq!(at_each(&[lookup(6, &[chained])]), [1, 326, 1, 1]);
        // A context that is not chained has the one: here of 5 steps, 6 with the rule, and
        // once 5.
        let plain = by_sets(2, &[1, 1, 3], &[&before], &[Some(100)], &[2, 0, 9]);
        assert_eq!(at_each(&[lookup(5, &[plain])]), [1, 77, 1, 1]);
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
        // The subtables are two steps each, at every glyph: 40 of them here before that one.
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

    /// A lookup of type `kind` and flag `flag` that has the subtable `subtable` `count` times.
    fn repeated(kind: u16, flag: &[u16], count: u16, subtable: &[u8]) -> Vec<u8> {
        let (flag, set) = flag.split_first().expect("a flag");
        let at = 6 + 2 * count + 2 * u16::try_from(set.len()).expect("one");
        let mut lookup = be(&[kind, *flag, count]);
        lookup.extend(be(&vec![at; usize::from(count)]));
        lookup.extend(be(set));
        lookup.extend(subtable);
        lookup
    }

    /// A coverage of glyph 3 and others, 5,000 in all: six steps to search.
    fn wide() -> Vec<u16> {
        [1, 5_000, 3].into_iter().chain(5_001..10_000).collect()
    }

    #[test]
    fn a_coverage_counts_by_its_size_for_each_subtable_that_has_it() {
        // Substitutions, of kinds that have nothing for the glyph: a step and a search each.
        let subtables = [
            (1, by_sets(2, &wide(), &[], &[], &[])),
            (2, by_sets(1, &wide(), &[], &[], &[])),
            (4, by_sets(1, &wide(), &[], &[], &[])),
        ];
        for (kind, subtable) in subtables {
            let every = (2 + 40 * 7_u64).div_ceil(8);
            assert_eq!(at_each(&[repeated(kind, &[0], 40, &subtable)]), [every; 4]);
            let mut extension = be(&[1, kind, 0, 8]);
            extension.extend(&subtable);
            assert_eq!(at_each(&[repeated(7, &[0], 40, &extension)]), [every; 4]);
        }
        // Contexts by coverages, of six steps for each glyph: one taken besides glyph 3, one
        // before and one after it.
        let wide = wide();
        let steps = |own: u64| [2 + 40 * 2, 2 + 40 * (2 + own)].map(|steps| steps.div_ceil(8));
        let context = |fields: &[u16], own| {
            let kind = fields[0];
            let mut fields = fields[1..].to_vec();
            let at = u16::try_from(2 * (fields.len() + 1)).expect("small");
            // 0 stands for the coverage of glyph 3, 1 for the wide one after it.
            let coverages: Vec<usize> = (0..fields.len()).filter(|&i| fields[i] > 900).collect();
            for i in coverages {
                fields[i] = at + 6 * (fields[i] - 901);
            }
            fields.push(0);
            fields.extend([1, 1, 3]);
            fields.extend(&wide);
            let [other, glyph] = steps(own);
            let each = at_each(&[repeated(kind, &[0], 40, &be(&fields))]);
            assert_eq!(each, [other, glyph, other, other], "{kind}");
        };
        context(&[5, 3, 2, 0, 901, 902], 3 + 6);
        context(&[6, 3, 1, 902, 1, 901, 1, 902], 6 + 3 + 6);
        context(&[8, 1, 901, 1, 902, 1, 902], 6 + 6);
    }

    #[test]
    fn a_positioning_counts_what_it_searches_for_the_glyph_next_to_it() {
        let ranges = |count: u16| -> Vec<u16> {
            let ranges = (0..count).flat_map(|i| [10 + 2 * i, 10 + 2 * i, 1]);
            [2, count].into_iter().chain(ranges).collect()
        };
        let of = |kind: u16, count: u16, subtable: &[u8]| {
            let gpos = repeated(kind, &[0], count, subtable);
            let data = crate::testing::with_layout(minimal(), (b"GPOS", b"kern"), &[gpos], &[0]);
            let costs = costs(&data, 0);
            [2, 3].map(|glyph| costs.start(false, 0, std::iter::once(glyph)).visits)
        };
        // For each of `count` subtables a step and the search of the first coverage; at glyph
        // 3 the comparison of the glyph next to it and its searches, of `own` steps.
        let steps = |count: u64, first: u64, own: u64| {
            let steps = [1 + first, 1 + first + 1 + own];
            steps.map(|steps| (2 + count * steps).div_ceil(8))
        };
        // Pairs: the set of the first glyph, of any size; the classes of both.
        let glyph = [1, 1, 3];
        assert_eq!(of(2, 40, &be(&[1, 10, 0, 0, 0, 1, 1, 3])), steps(40, 1, 8));
        let (first, second) = (ranges(1_024), ranges(256));
        let mut pairs = vec![2, 16, 0, 0, 22, 22 + 2 * 3_074, 1, 1];
        pairs.extend(glyph);
        pairs.extend(&first);
        pairs.extend(&second);
        assert_eq!(of(2, 40, &be(&pairs)), steps(40, 1, 5 + 4));
        // One that joins on: the coverage again. A mark: that of what it goes on.
        assert_eq!(
            of(3, 6, &be(&[&[1, 6, 0][..], &wide()].concat())),
            steps(6, 6, 6)
        );
        for kind in [4, 5, 6] {
            let mark = [&[1, 12, 18, 1, 0, 0][..], &glyph, &wide()].concat();
            assert_eq!(of(kind, 40, &be(&mark)), steps(40, 1, 6), "{kind}");
        }
    }

    #[test]
    fn a_lookup_counts_the_search_for_each_glyph_in_its_set_of_marks() {
        // Four sets: two glyphs too far from each other for a page, 5,000, 512 in a row, and
        // 513.
        let sets: [Vec<u16>; 4] = [
            vec![1, 2, 3, 515],
            wide(),
            vec![2, 1, 3, 514, 0],
            vec![2, 1, 3, 515, 0],
        ];
        let mut gdef = be(&[1, 2, 0, 0, 0, 0, 14, 1, 4]);
        let mut at = 4 + 4 * 4;
        for set in &sets {
            gdef.extend(be(&[0, at]));
            at += 2 * u16::try_from(set.len()).expect("small");
        }
        gdef.extend(be(&sets.concat()));
        let at_each = |lookup: Vec<u8>| {
            let data = with_lookups(minimal(), &[lookup], &[0]);
            let costs = costs(&with_table(data, b"GDEF", &gdef), 0);
            [2, 3].map(|glyph| costs.start(true, 0, std::iter::once(glyph)).visits)
        };
        // 100 rules or ligatures of glyph 3 and another; the flag, and the number of the set.
        let rules = by_sets(1, &[1, 1, 3], &[], &[Some(100)], &[2, 0, 9]);
        let ligatures = by_sets(1, &[1, 1, 3], &[], &[Some(100)], &[4, 2, 9]);
        let steps = |filter: u64| [4 + filter, 4 + filter + 100 * (2 + filter)];
        for (kind, subtable) in [(5, &rules), (4, &ligatures)] {
            let sets = [
                (&[0x10, 0][..], 1),
                (&[0x10, 1], 6),
                (&[0x10, 2], 0),
                (&[0x10, 3], 1),
                (&[0], 0),
            ];
            for (flag, filter) in sets {
                let each = at_each(repeated(kind, flag, 1, subtable));
                assert_eq!(
                    each,
                    steps(filter).map(|steps| steps.div_ceil(8)),
                    "{flag:?}"
                );
            }
        }
        // By coverages: three steps for each of the two glyphs, and the set's.
        let context = be(&[3, 2, 0, 10, 10, 1, 1, 3]);
        let each = at_each(repeated(5, &[0x10, 1], 40, &context));
        assert_eq!(
            each,
            [8 + 40 * 2, 8 + 40 * (2 + 2 * 9)].map(|steps: u64| steps.div_ceil(8))
        );
        // Positioning: the set's for the glyph next to it too, which is compared, then looked
        // for in the set of pairs, by its class, or in the coverage of those that join on.
        let pairs = be(&[1, 10, 0, 0, 0, 1, 1, 3]);
        let classes = be(&[2, 16, 0, 0, 22, 22, 1, 1, 1, 1, 3, 2, 0]);
        let joins = be(&[1, 6, 0, 1, 1, 3]);
        for (kind, subtable, own) in [(2, pairs, 8), (2, classes, 2), (3, joins, 1)] {
            let gpos = repeated(kind, &[0x10, 1], 40, &subtable);
            let data = crate::testing::with_layout(minimal(), (b"GPOS", b"kern"), &[gpos], &[0]);
            let costs = costs(&with_table(data, b"GDEF", &gdef), 0);
            let each = [2, 3].map(|glyph| costs.start(false, 0, std::iter::once(glyph)).visits);
            let steps = [8 + 40 * 2, 8 + 40 * (2 + 1 + 6 + own)];
            assert_eq!(each, steps.map(|steps: u64| steps.div_ceil(8)), "{kind}");
        }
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
        // 100 rules of two steps for its first glyph, then two coverages. A search among as
        // many ranges takes six steps, for the first coverage of each subtable too.
        let rules = by_sets(1, &coverage, &[], &[Some(100)], &[2, 0, 9]);
        let every = (2 + 200 * (7 + 200_u64)).div_ceil(8);
        assert_eq!(shared(rules), [every; 4]);
        let mut coverages = vec![3, 2, 0, 10, 10];
        coverages.extend(&coverage);
        let every = (2 + 200 * (7 + 2 * 6_u64)).div_ceil(8);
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
        // To find a class among 1,000 ranges, 6 KB, takes five steps for each glyph,
        // and for the glyph itself.
        let ranges = (0..1_000).flat_map(|i| [3 + 2 * i, 3 + 2 * i, 1 + i.min(1)]);
        let classes: Vec<u16> = [2, 1_000].into_iter().chain(ranges).collect();
        let costs_with = |last: u16| {
            let sets = [None, Some(100)];
            let rules = by_sets(2, &[2, 1, 0, last, 0], &[&classes], &sets, &[2, 0, 9]);
            at_each(&[lookup(5, &[rules])])
        };
        assert_eq!(costs_with(2_000), [2, 77, 2, 2]);
        assert_eq!(costs_with(10_000), [77; 4]);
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
        let few = costs(&data, 0);
        let kept = |costs: &Costs| -> usize {
            let tables = [&costs.substituting, &costs.positioning];
            let visits = tables.into_iter().flat_map(|table| &table.visits);
            visits.map(|(_, visit)| visit.size()).sum()
        };
        // What the first costs at each glyph is kept, and one number for each other up to the
        // limit.
        assert!(few.positioning.visits[0].1.from.len() > 1_900 && kept(&few) > 16_000);
        assert!(kept(&few) <= data.len() / 4 + 16_384);
        assert!((2..400).contains(&few.positioning.visits.len()));
        // The rest cost no less, wherever they are: the first takes 81 steps at most, two rules
        // of 39 glyphs and the class of its own, besides four.
        assert_eq!(few.most(false, 0), 11);
        assert!((0..400).all(|index| few.most(false, index) >= 11 && few.most(true, index) >= 11));

        // An entry of the lookup list takes two bytes, and 30,000 can name one lookup.
        // Its one rule is of 300 glyphs.
        let rule: Vec<u16> = [300, 0].into_iter().chain(4..303).collect();
        let rules = by_sets(1, &[1, 1, 3], &[], &[Some(1)], &rule);
        let mut lookups = vec![Vec::new(); 29_999];
        lookups.push(lookup(5, &[rules]));
        let data = with_lookups(minimal(), &lookups, &[0]);
        let many = costs(&data, 0);
        assert!(kept(&many) > 16_000 && kept(&many) <= data.len() / 4 + 16_384);
        assert!((0..30_000).all(|index| many.most(true, index) == 38));
        let start = |index| many.start(true, index, [2, 3].into_iter()).visits;
        assert_eq!((start(0), start(29_999)), (1 + 38, 2 * 38));
    }

    #[test]
    fn a_lookup_with_too_much_to_keep_does_not_change_the_others() {
        // Its costs change from each of 5,000 glyphs to the next, 40 KB, more than may be kept
        // of the file: it counts at every glyph as at its costliest, 81 steps at most and four
        // besides. The other tries nothing.
        let classes: Vec<u16> = [1, 0, 5_000]
            .into_iter()
            .chain([1, 2].repeat(2_500))
            .collect();
        let rule: Vec<u16> = [40, 0].into_iter().chain([2; 39]).collect();
        let sets = [None, Some(1), Some(2)];
        let changing = by_sets(2, &[2, 1, 0, 4_999, 0], &[&classes], &sets, &rule);
        let single = be(&[1, 6, 0, 1, 1, 3]);
        let lookups = [lookup(5, &[changing]), lookup(1, &[single])];
        let data = with_lookups(minimal(), &lookups, &[0]);
        let costs = costs(&data, 0);
        assert_eq!([0, 1].map(|index| costs.most(true, index)), [11, 1]);
        let start = costs.start(true, 0, [0, 1, 2].into_iter());
        assert_eq!((start.visits, start.finding), (3 * 11, 0));
    }

    #[test]
    fn each_lookup_has_its_own_costs_whichever_is_worked_out_first() {
        // The rules of the first lead to the third.
        let rules = |count, rule: &[u16]| {
            let rules = by_sets(1, &[1, 1, 3], &[], &[Some(count)], rule);
            lookup(5, &[rules])
        };
        let lookups = [
            rules(100, &[2, 1, 9, 0, 2]),
            rules(50, &[2, 0, 9]),
            rules(200, &[2, 0, 9]),
        ];
        let costs = costs(&with_lookups(minimal(), &lookups, &[0]), 0);
        let most = [0, 1, 2].map(|index| costs.most(true, index));
        assert_eq!(most, [26, 13, 51]);
    }

    #[test]
    fn a_lookup_list_has_no_more_lookups_than_its_table_has_room_for() {
        // It is at byte 10 and says that it has 65,535, but the table ends 90 bytes on.
        let mut table = be(&[1, 0, 0, 0, 10, u16::MAX]);
        table.resize(100, 0);
        let left = Reading::of(table.len());
        assert_eq!(Lookups::new(&table, true, &[], left).known.len(), 45);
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
