//! How much work one glyph can cause HarfRust when a font turns it into many, or has a rule
//! apply other lookups to it again and again, read from the tables before the face is used
//! (#405).
//!
//! HarfRust's result does not show either: glyphs can be joined into one again before it
//! ends. The shaper can count such work as it goes, but that costs time for every lookup and
//! substitution, so it does so only for a face of many lookups and one this module finds.
//! What it finds is an upper bound, not what a text takes: a face past the shaper's limit is
//! watched, never refused for it.

use super::{Counter, each_aat_subtable, table_directory, u16_at, u32_at};

/// The work and glyphs past which this module counts no further.
const MOST: u64 = 1 << 20;

/// The most glyphs HarfRust keeps for each character of a long run (`MAX_LEN_FACTOR` in
/// harfrust 0.16.0).
const MOST_GLYPHS: u64 = 256;

/// The most rules, sets of rules, subtables and records this module reads of a table; one
/// that has more counts as [`MOST`].
const MAX_STEPS: u64 = 1 << 20;

/// How deep a rule may lead to lookups whose rules lead to others; deeper counts as
/// [`MOST`].
const MAX_DEPTH: usize = 8;

/// The visits of a glyph by lookups that one glyph of a text may cause at most, in face
/// `index` of the font file `data`: the lookups of `GSUB` and `GPOS`, once for each feature
/// that has them, as HarfRust may apply each in a stage of its own, those their rules lead
/// to, times the glyphs `GSUB` can turn one into. An AAT table that inserts glyphs counts as
/// [`MOST`], and so does a table with feature variations, whose features this module does
/// not read: they may have a lookup in more features than the feature list does.
pub(crate) fn work_per_glyph(data: &[u8], index: u32) -> u64 {
    let Some(directory) = table_directory(data, index) else {
        return 0;
    };
    let tables = u16_at(data, directory.saturating_add(4)).unwrap_or(0);
    let (mut glyphs, mut work) = (1, 0);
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
                if varies(table) {
                    return MOST;
                }
                let reach = Lookups::new(table, tag == b"GSUB").all();
                glyphs = reach.glyphs.max(glyphs);
                work = reach.work.saturating_add(work);
            }
            // The kind of a subtable is the low byte of its coverage in `morx` and the low
            // three bits in `mort`; 5 is insertion.
            b"morx" | b"mort" => {
                let (at, mask) = if tag == b"morx" { (7, 0xFF) } else { (3, 7) };
                let mut inserts = false;
                each_aat_subtable(data, (from, to), tag, |subtable| {
                    let kind = subtable.checked_add(at).and_then(|at| data.get(at));
                    inserts |= kind.is_some_and(|kind| kind & mask == 5);
                });
                if inserts {
                    return MOST;
                }
            }
            _ => {}
        }
    }
    glyphs.min(MOST_GLYPHS).saturating_mul(work).min(MOST)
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

    /// A lookup that keeps a glyph one glyph and applies no other.
    const ONE: Self = Self { glyphs: 1, work: 1 };

    /// The larger of both, each for itself.
    fn max(self, other: Self) -> Self {
        Self {
            glyphs: self.glyphs.max(other.glyphs),
            work: self.work.max(other.work),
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
    steps: u64,
}

impl<'a> Lookups<'a> {
    fn new(table: &'a [u8], gsub: bool) -> Self {
        let counter = Counter::new(table, gsub);
        // Offset 0: no lookup list.
        let list = counter.offset(0, 8).filter(|&list| list != 0);
        let count = list.and_then(|list| u16_at(table, list)).unwrap_or(0);
        Self {
            list: list.unwrap_or(0),
            counter,
            known: vec![None; usize::from(count)],
            steps: 0,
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

    /// Counts a step; returns whether there may be more.
    fn step(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        self.steps <= MAX_STEPS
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
        if let Some(lookup) = self.counter.offset(self.list, 2 + 2 * usize::from(index)) {
            let kind = u16_at(self.counter.table, lookup).unwrap_or(0);
            for subtable in self.counter.offsets(lookup, 4, 6) {
                if !self.step() {
                    return Reach::MOST;
                }
                reach = reach.max(self.subtable(kind, subtable, depth));
            }
        }
        if let Some(known) = self.known.get_mut(usize::from(index)) {
            *known = Some(reach);
        }
        reach
    }

    /// What the subtable at `at` of lookup type `kind` can make of one glyph.
    fn subtable(&mut self, kind: u16, at: usize, depth: usize) -> Reach {
        let table = self.counter.table;
        let extension = if self.counter.gsub { 7 } else { 9 };
        let (kind, at) = if kind == extension {
            let target = u16_at(table, at.saturating_add(2));
            let offset = u32_at(table, at.saturating_add(4))
                .and_then(|offset| at.checked_add(usize::try_from(offset).ok()?));
            match target.zip(offset) {
                Some(target) => target,
                None => return Reach::ONE,
            }
        } else {
            (kind, at)
        };
        // Where a context's count of rule sets and their offsets are, and whether its rules
        // look at the text around the glyphs they take.
        let (sets, chained) = match (self.counter.gsub, kind, u16_at(table, at)) {
            (true, 2, _) => return self.sequences(at),
            (true, 5, Some(1)) | (false, 7, Some(1)) => ((4, 6), false),
            (true, 5, Some(2)) | (false, 7, Some(2)) => ((6, 8), false),
            (true, 6, Some(1)) | (false, 8, Some(1)) => ((4, 6), true),
            (true, 6, Some(2)) | (false, 8, Some(2)) => ((10, 12), true),
            // Contexts by coverages: the subtable is the one rule.
            (true, 5, Some(3)) | (false, 7, Some(3)) => {
                let glyphs = usize::from(u16_at(table, at.saturating_add(2)).unwrap_or(0));
                return self.records(at.saturating_add(4), 2 * glyphs, depth);
            }
            (true, 6, Some(3)) | (false, 8, Some(3)) => {
                return self.chained_rule(at.saturating_add(2), 0, depth);
            }
            _ => return Reach::ONE,
        };
        let mut reach = Reach::ONE;
        for set in self.counter.offsets(at, sets.0, sets.1) {
            if !self.step() {
                return Reach::MOST;
            }
            // Offset 0: no rules for the glyph or class.
            if set == at {
                continue;
            }
            for rule in self.counter.offsets(set, 0, 2) {
                if !self.step() {
                    return Reach::MOST;
                }
                reach = reach.max(if chained {
                    self.chained_rule(rule, 1, depth)
                } else {
                    // The first glyph is the one the set is for.
                    let glyphs = usize::from(u16_at(table, rule).unwrap_or(0));
                    self.records(rule.saturating_add(2), 2 * glyphs.saturating_sub(1), depth)
                });
            }
        }
        reach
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

    /// What the chained rule whose count of glyphs before is at `at` makes of one glyph; the
    /// count of the glyphs it takes counts `implied` that it does not list.
    fn chained_rule(&mut self, at: usize, implied: usize, depth: usize) -> Reach {
        let table = self.counter.table;
        let count = |at: usize| usize::from(u16_at(table, at).unwrap_or(0));
        let input = at.saturating_add(2 + 2 * count(at));
        let ahead = input.saturating_add(2 + 2 * count(input).saturating_sub(implied));
        let records = ahead.saturating_add(2 + 2 * count(ahead));
        self.records(records, 0, depth)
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

    /// The bound for the test font with the lookups `lookups`, all applied.
    fn of(lookups: &[Vec<u8>]) -> u64 {
        let applied: Vec<u16> = (0..).take(lookups.len()).collect();
        work_per_glyph(&with_lookups(minimal(), lookups, &applied), 0)
    }

    #[test]
    fn each_lookup_visits_each_glyph_a_glyph_can_become() {
        assert_eq!(work_per_glyph(&minimal(), 0), 0);
        assert_eq!(of(&[swaps()]), 1);
        assert_eq!(of(&[swaps(), swaps(), joins(3)]), 3);
        assert_eq!(of(&[multiplies(2, 5), swaps(), joins(5)]), 15);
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
        let made = 5 * 9 * (1 + 3);
        let of = |context: Vec<u8>| of(&[multiplies(3, 5), context]);
        // Two glyphs taken, two records.
        assert_eq!(of(by_sets(5, 1, &[0], rule(&[2, 2, 3]))), made);
        assert_eq!(of(by_sets(5, 2, &[0, 0], rule(&[2, 2, 3]))), made);
        // One glyph before, two taken, two after, two records.
        let chained = [1, 3, 2, 3, 2, 3, 3, 2];
        assert_eq!(of(by_sets(6, 1, &[0], rule(&chained))), made);
        assert_eq!(of(by_sets(6, 2, &[0, 0, 0, 0], rule(&chained))), made);
        // By coverages: the subtable is the rule, which lists all the glyphs it takes.
        let whole = |kind: u16, lists: &[u16]| {
            let mut lookup = vec![kind, 0, 1, 8, 3];
            lookup.extend(rule(lists));
            be(&lookup)
        };
        assert_eq!(of(whole(5, &[2, 2, 0, 0])), made);
        assert_eq!(of(whole(6, &[1, 0, 2, 0, 0, 2, 0, 0, 2])), made);
        // Through an extension.
        let mut extension = be(&[7, 0, 1, 8, 1, 6, 0, 8]);
        extension.extend(&whole(6, &[1, 0, 2, 0, 0, 2, 0, 0, 2])[8..]);
        assert_eq!(of(extension), made);
        // In `GPOS`, whose lookups make no glyphs, but cost their visits.
        let gpos = |lookup: Vec<u8>| {
            let mut table = be(&[1, 0, 10, 12, 14, 0, 0, 2, 6, 6]);
            table.extend(lookup);
            work_per_glyph(&with_table(minimal(), b"GPOS", &table), 0)
        };
        assert_eq!(gpos(be(&[1, 0, 0])), 2);
        // Both lookups are the one context, whose rule leads to itself.
        assert_eq!(gpos(whole(7, &[2, 2, 0, 0])), MOST);
        assert_eq!(gpos(whole(8, &[1, 0, 2, 0, 0, 2, 0, 0, 2])), MOST);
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
        assert_eq!(of(&[lookup]), 1_001);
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
