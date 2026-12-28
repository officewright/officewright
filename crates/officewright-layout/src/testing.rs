//! Fonts for the unit tests: officewright-font's own test font, and copies of it with a
//! table changed; and EMF pictures.

use officewright_font::{FontBook, FontFace, FontOrigin};

/// officewright-font's test font "Officewright Test": 1000 units per em; glyphs 0
/// `.notdef`, 1 space, 2 `A`, 3 acute and 4 `Á`; `usWinAscent` 900, `usWinDescent` 250;
/// typographic and `hhea` ascender 800, descender -200, line gap 90; `USE_TYPO_METRICS`
/// not set.
pub(crate) fn minimal() -> Vec<u8> {
    include_bytes!("../../officewright-font/tests/data/minimal.ttf").to_vec()
}

/// Where table `tag` starts.
fn table(font: &[u8], tag: &[u8; 4]) -> usize {
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&record| &font[record..record + 4] == tag)
        .map(|record| {
            u32::from_be_bytes(font[record + 8..record + 12].try_into().unwrap()) as usize
        })
        .expect("the table")
}

/// `font` with the bytes at `offset` of table `tag` replaced by `bytes`.
pub(crate) fn patched(mut font: Vec<u8>, tag: &[u8; 4], offset: usize, bytes: &[u8]) -> Vec<u8> {
    let at = table(&font, tag) + offset;
    font[at..at + bytes.len()].copy_from_slice(bytes);
    font
}

/// `font` with `USE_TYPO_METRICS` (bit 7 of `fsSelection`) set.
pub(crate) fn with_typo_metrics(font: Vec<u8>) -> Vec<u8> {
    let at = table(&font, b"OS/2") + 62;
    let selection = u16::from_be_bytes([font[at], font[at + 1]]) | 0x80;
    patched(font, b"OS/2", 62, &selection.to_be_bytes())
}

/// `font` with the code pages `pages` (`ulCodePageRange1` of the `OS/2` table).
pub(crate) fn with_code_pages(font: Vec<u8>, pages: u32) -> Vec<u8> {
    patched(font, b"OS/2", 78, &pages.to_be_bytes())
}

/// `font` with the family name changed from "Officewright Test" to another of the same
/// length, so that a book can hold both.
pub(crate) fn renamed(font: Vec<u8>, family: &str) -> Vec<u8> {
    let from: Vec<u8> = "Officewright Test"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let to: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert_eq!(
        from.len(),
        to.len(),
        "the new family name must have 17 characters"
    );
    let mut font = font;
    let mut at = 0;
    while let Some(found) = font[at..]
        .windows(from.len())
        .position(|w| w == from.as_slice())
    {
        font[at + found..at + found + to.len()].copy_from_slice(&to);
        at += found + to.len();
    }
    font
}

pub(crate) fn face(font: Vec<u8>) -> FontFace {
    FontFace::from_bytes(font, 0).expect("the test font")
}

/// A book of the given fonts.
pub(crate) fn book(fonts: Vec<Vec<u8>>) -> FontBook {
    let mut book = FontBook::new();
    for font in fonts {
        book.add_bytes(font, FontOrigin::Document)
            .expect("the test font");
    }
    book
}

/// `font` with a new `name` table that names the family `family`, appended at the end of
/// the file; the old table stays, unused.
pub(crate) fn with_family(font: Vec<u8>, family: &str) -> Vec<u8> {
    with_names(font, family, &[])
}

/// `font` of the family `family`, as [`with_family`] names it, with the typographic family
/// name `typographic` (name ID 16) besides, which Word does not find a font by.
pub(crate) fn with_typographic_family(font: Vec<u8>, family: &str, typographic: &str) -> Vec<u8> {
    with_names(font, family, &[(16, typographic)])
}

/// `font` as a variable font of the family `family`, as [`with_family`] names it, whose
/// weights have the names Regular, its default instance, and `instance`.
pub(crate) fn with_instance(font: Vec<u8>, family: &str, instance: &str) -> Vec<u8> {
    let font = with_names(font, family, &[(256, "Regular"), (257, instance)]);
    let mut table = Vec::new();
    // The version, where the axes start, the size of an axis and that of an instance.
    for value in [1u16, 0, 16, 2, 1, 20, 2, 8] {
        table.extend_from_slice(&value.to_be_bytes());
    }
    let fixed = |weight: u32| (weight << 16).to_be_bytes();
    // The one axis: its least, default and greatest value, its flags and its name.
    table.extend_from_slice(b"wght");
    for weight in [400, 400, 700] {
        table.extend_from_slice(&fixed(weight));
    }
    table.extend_from_slice(&[0, 0, 1, 0]);
    for (name, weight) in [(256u16, 400), (257, 500)] {
        table.extend_from_slice(&name.to_be_bytes());
        table.extend_from_slice(&[0, 0]);
        table.extend_from_slice(&fixed(weight));
    }
    with_table(font, b"fvar", &table)
}

/// `font` with a new `name` table that names the family `family` and holds the names `more`
/// of further IDs besides.
fn with_names(font: Vec<u8>, family: &str, more: &[(u16, &str)]) -> Vec<u8> {
    let postscript = family.replace(' ', "");
    let mut names = vec![(1, family), (2, "Regular"), (4, family), (6, &postscript)];
    names.extend_from_slice(more);
    let mut strings = Vec::new();
    let mut records = Vec::new();
    for (id, text) in &names {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for value in [
            3u16,
            1,
            0x409,
            *id,
            bytes.len() as u16,
            strings.len() as u16,
        ] {
            records.extend_from_slice(&value.to_be_bytes());
        }
        strings.extend_from_slice(&bytes);
    }
    let mut table = Vec::new();
    for value in [0u16, names.len() as u16, (6 + records.len()) as u16] {
        table.extend_from_slice(&value.to_be_bytes());
    }
    table.extend_from_slice(&records);
    table.extend_from_slice(&strings);
    let mut font = font;
    while font.len() % 4 != 0 {
        font.push(0);
    }
    let offset = font.len() as u32;
    font.extend_from_slice(&table);
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let record = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&record| &font[record..record + 4] == b"name")
        .expect("a name table");
    font[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
    font[record + 12..record + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    font
}

/// `font` (the test font) with its glyph of `A` mapped from `.` instead, in both
/// subtables of its `cmap`, which share one format 4 table: a font with a period and no
/// `A`.
pub(crate) fn with_period(font: Vec<u8>) -> Vec<u8> {
    // The second segment is `A` alone.
    remapped(font, 1, 0x41, 0x2E)
}

/// `font` (the test font) with its glyph of the acute mapped from the soft hyphen
/// (U+00AD) instead, as [`with_period`] does: a font that is no symbol font and has a
/// soft hyphen.
pub(crate) fn with_soft_hyphen(font: Vec<u8>) -> Vec<u8> {
    // The third segment is the acute (U+00B4) alone.
    remapped(font, 2, 0xB4, 0xAD)
}

/// `font` (the test font) with each of its glyphs mapped from the code U+F000 above its
/// character instead, in both subtables of its `cmap`, as [`with_period`] does: a font
/// that is no symbol font and has its glyphs at private-use codes only.
pub(crate) fn with_codes_raised(font: Vec<u8>) -> Vec<u8> {
    [0x20, 0x41, 0xB4, 0xC1]
        .into_iter()
        .enumerate()
        .fold(font, |font, (index, ch)| {
            remapped(font, index, ch, 0xF000 | ch)
        })
}

/// `font` (the test font) as a symbol font that maps its codes as symbol fonts do: both
/// subtables of its `cmap` are Windows symbol ones (platform 3, encoding 0), and map each
/// of its glyphs from the code U+F000 above its character.
pub(crate) fn with_symbol_cmap(font: Vec<u8>) -> Vec<u8> {
    with_low_symbol_cmap(with_codes_raised(font))
}

/// `font` (the test font) as a symbol font, as [`with_symbol_cmap`] makes it, with its glyph
/// of the acute mapped from U+F0AD, the code of a soft hyphen, instead.
pub(crate) fn with_symbol_soft_hyphen(font: Vec<u8>) -> Vec<u8> {
    let font = [
        (0x20, 0xF020),
        (0x41, 0xF041),
        (0xB4, 0xF0AD),
        (0xC1, 0xF0C1),
    ]
    .into_iter()
    .enumerate()
    .fold(font, |font, (index, (from, to))| {
        remapped(font, index, from, to)
    });
    with_low_symbol_cmap(font)
}

/// `font` (the test font) as a symbol font that maps its codes at U+0020 to U+00FF:
/// both subtables of its `cmap` are Windows symbol ones (platform 3, encoding 0), and map
/// each of its glyphs from its character.
pub(crate) fn with_low_symbol_cmap(mut font: Vec<u8>) -> Vec<u8> {
    let cmap = table(&font, b"cmap");
    for record in 0..2 {
        let at = cmap + 4 + 8 * record;
        font[at..at + 4].copy_from_slice(&[0, 3, 0, 0]);
    }
    font
}

/// `font` (the test font) as a symbol font, as [`with_symbol_cmap`] makes it, with its
/// glyph of `A` at code F061, the code of `a`, and none at F041: a symbol font with a
/// lower-case letter.
pub(crate) fn with_symbol_small_a(font: Vec<u8>) -> Vec<u8> {
    // The second segment is F041 alone once the codes are raised.
    with_low_symbol_cmap(remapped(with_codes_raised(font), 1, 0xF041, 0xF061))
}

/// `font` (the test font) as a symbol font, as [`with_symbol_cmap`] makes it, with its
/// glyph of `A` at code F02D: a symbol font with a code 2D and no U+2011.
pub(crate) fn with_symbol_hyphen(font: Vec<u8>) -> Vec<u8> {
    with_low_symbol_cmap(with_raised_hyphen(font))
}

/// `font` (the test font) as [`with_symbol_hyphen`] makes it, but no symbol font: its
/// `cmap` stays a Unicode one, with its glyph of `A` at code F02D.
pub(crate) fn with_raised_hyphen(font: Vec<u8>) -> Vec<u8> {
    // The second segment is F041 alone once the codes are raised.
    remapped(with_codes_raised(font), 1, 0xF041, 0xF02D)
}

/// `font` (the test font) with its glyph of `Á` mapped from the non-breaking hyphen
/// (U+2011) instead, as [`with_period`] does: a font with a glyph of its own for it.
pub(crate) fn with_non_breaking_hyphen(font: Vec<u8>) -> Vec<u8> {
    // The fourth segment is `Á` alone.
    remapped(font, 3, 0xC1, 0x2011)
}

/// `font` (the test font) with its glyph of `Á` mapped from the combining acute (U+0301)
/// instead, as [`with_period`] does: a font with a mark.
pub(crate) fn with_combining_acute(font: Vec<u8>) -> Vec<u8> {
    // The fourth segment is `Á` alone.
    remapped(font, 3, 0xC1, 0x301)
}

/// `font` (the test font) with its glyph of the acute mapped from the middle dot instead,
/// as [`with_period`] does: a font with a leader's character that is not its glyph of `A`.
pub(crate) fn with_middle_dot(font: Vec<u8>) -> Vec<u8> {
    // The third segment is the acute alone.
    remapped(font, 2, 0xB4, 0xB7)
}

/// `font` (the test font) with its glyph of `Á` mapped from the ideograph 中 (U+4E2D)
/// instead, as [`with_period`] does: a font for East Asian text.
pub(crate) fn with_ideograph(font: Vec<u8>) -> Vec<u8> {
    // The fourth segment is `Á` alone.
    remapped(font, 3, 0xC1, 0x4E2D)
}

/// `font` (the test font) with its glyph of `Á` mapped from the dotted circle (U+25CC)
/// instead, as [`with_period`] does, which HarfRust draws before a mark without a base.
pub(crate) fn with_dotted_circle(font: Vec<u8>) -> Vec<u8> {
    // The fourth segment is `Á` alone.
    remapped(font, 3, 0xC1, 0x25CC)
}

/// `font` with the left side bearing `bearing` for its glyph `glyph`, one with an advance width
/// of its own.
pub(crate) fn with_side_bearing(font: Vec<u8>, glyph: usize, bearing: i16) -> Vec<u8> {
    patched(font, b"hmtx", 4 * glyph + 2, &bearing.to_be_bytes())
}

/// `font`, a TrueType font with long `loca` offsets such as the test font, with glyph
/// `glyph` damaged: its `loca` entry starts it past the end of `glyf`, so that it, and the
/// glyph before it, which ends there, cannot be subset (#217).
pub(crate) fn with_damaged_glyph(font: Vec<u8>, glyph: usize) -> Vec<u8> {
    patched(font, b"loca", 4 * glyph, &0x0100_0000_u32.to_be_bytes())
}

/// `font` (the test font) with its glyph of `A` mapped from the hyphen-minus instead, as
/// [`with_period`] does: a font whose hyphen [`with_multiplied_a`] multiplies.
pub(crate) fn with_hyphen(font: Vec<u8>) -> Vec<u8> {
    remapped(font, 1, 0x41, 0x2D)
}

/// `font` with segment `index` of its format 4 `cmap`, character `from` alone, mapped
/// from `to` instead, to the glyph its delta gives `from`; `to` must keep the segments
/// in order.
pub(crate) fn remapped(font: Vec<u8>, index: usize, from: u16, to: u16) -> Vec<u8> {
    let cmap = table(&font, b"cmap");
    let subtable =
        cmap + u32::from_be_bytes(font[cmap + 8..cmap + 12].try_into().unwrap()) as usize;
    let segments_x2 = usize::from(u16::from_be_bytes([font[subtable + 6], font[subtable + 7]]));
    let end = subtable + 14 + 2 * index;
    let start = subtable + 16 + segments_x2 + 2 * index;
    let delta = subtable + 16 + 2 * segments_x2 + 2 * index;
    let range_offset = subtable + 16 + 3 * segments_x2 + 2 * index;
    assert_eq!(
        (&font[end..end + 2], &font[start..start + 2]),
        (&from.to_be_bytes()[..], &from.to_be_bytes()[..]),
        "the segment of {from:04X}"
    );
    assert_eq!(
        &font[range_offset..range_offset + 2],
        &[0, 0],
        "the segment of {from:04X} maps by its delta"
    );
    let glyph = from.wrapping_add(u16::from_be_bytes([font[delta], font[delta + 1]]));
    let mut font = font;
    font[end..end + 2].copy_from_slice(&to.to_be_bytes());
    font[start..start + 2].copy_from_slice(&to.to_be_bytes());
    font[delta..delta + 2].copy_from_slice(&glyph.wrapping_sub(to).to_be_bytes());
    font
}

/// `font` (the test font) with a `GSUB` table whose `ccmp` feature turns `A` (glyph 2)
/// into `copies` glyphs of `A` by one multiple substitution: a script list of `DFLT`, a
/// feature list of `ccmp`, and one lookup of type 2.
pub(crate) fn with_multiplied_a(font: Vec<u8>, copies: u16) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    // Offsets from the start of the table: header 10, script list at 10.
    let script_list = 10u16;
    let mut gsub = be(&[1, 0, script_list, 0, 0]);
    // Script list: one record, DFLT, its script 8 bytes in; the script: its default
    // language system 4 bytes in, no others; the language system: feature 0 alone.
    gsub.extend(be(&[1]));
    gsub.extend(b"DFLT");
    gsub.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    let feature_list = u16::try_from(gsub.len()).expect("small");
    // Feature list: one record, ccmp, its feature 8 bytes in; the feature: lookup 0.
    gsub.extend(be(&[1]));
    gsub.extend(b"ccmp");
    gsub.extend(be(&[8, 0, 1, 0]));
    let lookup_list = u16::try_from(gsub.len()).expect("small");
    // Lookup list: one lookup, 4 bytes in; the lookup: type 2, its subtable 8 bytes in;
    // the subtable: format 1, its coverage after the sequence, one sequence 8 bytes in.
    gsub.extend(be(&[1, 4, 2, 0, 1, 8]));
    let coverage = 8 + 2 + 2 * copies;
    gsub.extend(be(&[1, coverage, 1, 8, copies]));
    gsub.extend(be(&vec![2; usize::from(copies)]));
    gsub.extend(be(&[1, 1, 2]));
    gsub[6..8].copy_from_slice(&feature_list.to_be_bytes());
    gsub[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, b"GSUB", &gsub)
}

/// `font` (the test font) with a `GSUB` table whose `ccmp` feature turns `A` (glyph 2)
/// into `copies` glyphs 3, then applies `swaps` single substitutions, which turn glyph 3
/// into glyph 4 and back by turns: the font of the reproduction of #405, which makes
/// HarfRust apply every lookup to every glyph it multiplied.
pub(crate) fn with_multiplied_a_and_swaps(font: Vec<u8>, copies: u16, swaps: u16) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let lookups = swaps + 1;
    let mut gsub = be(&[1, 0, 10, 0, 0]);
    // Script list: DFLT, whose default language system has feature 0 alone.
    gsub.extend(be(&[1]));
    gsub.extend(b"DFLT");
    gsub.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    let feature_list = u16::try_from(gsub.len()).expect("small");
    // Feature list: ccmp, with every lookup in order.
    gsub.extend(be(&[1]));
    gsub.extend(b"ccmp");
    gsub.extend(be(&[8, 0, lookups]));
    gsub.extend(be(&(0..lookups).collect::<Vec<u16>>()));
    let lookup_list = u16::try_from(gsub.len()).expect("small");
    // Lookup list: the offsets, then each lookup with its subtable and coverage.
    let multiple = be(&[2, 0, 1, 8, 1, 8 + 2 + 2 * copies, 1, 8, copies])
        .into_iter()
        .chain(be(&vec![3; usize::from(copies)]))
        .chain(be(&[1, 1, 2]))
        .collect::<Vec<u8>>();
    let single = |from: u16, delta: i16| -> Vec<u8> {
        let mut lookup = be(&[1, 0, 1, 8, 1, 6]);
        lookup.extend(delta.to_be_bytes());
        lookup.extend(be(&[1, 1, from]));
        lookup
    };
    let mut bodies = vec![multiple];
    for swap in 0..swaps {
        bodies.push(if swap % 2 == 0 {
            single(3, 1)
        } else {
            single(4, -1)
        });
    }
    let mut offset = 2 + 2 * lookups;
    let mut list = be(&[lookups]);
    for body in &bodies {
        list.extend(be(&[offset]));
        offset += u16::try_from(body.len()).expect("small");
    }
    gsub.extend(list);
    for body in bodies {
        gsub.extend(body);
    }
    gsub[6..8].copy_from_slice(&feature_list.to_be_bytes());
    gsub[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, b"GSUB", &gsub)
}

/// `font` (the test font) with a `GSUB` table whose `ccmp` feature turns `A` (glyph 2)
/// into `copies` glyphs of `A`, then has `unused` lookups more, which substitute one
/// glyph from 4 (`Á`) up alone, 4,000 of them sharing one table for each glyph, within the
/// check of the layout tables: a face of many lookups that HarfRust skips for text
/// without those glyphs, so that its work counts far more than it takes (#405).
pub(crate) fn with_multiplied_a_and_unused_lookups(
    font: Vec<u8>,
    copies: u16,
    unused: u16,
) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let lookups = unused.checked_add(1).expect("fewer lookups");
    let mut gsub = be(&[1, 0, 10, 0, 0]);
    // Script list: DFLT, whose default language system has feature 0 alone.
    gsub.extend(be(&[1]));
    gsub.extend(b"DFLT");
    gsub.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    let feature_list = u16::try_from(gsub.len()).expect("small");
    // Feature list: ccmp, with every lookup in order.
    gsub.extend(be(&[1]));
    gsub.extend(b"ccmp");
    gsub.extend(be(&[8, 0, lookups]));
    gsub.extend(be(&(0..lookups).collect::<Vec<u16>>()));
    let lookup_list = u16::try_from(gsub.len()).expect("small");
    // Lookup list: the offsets, the multiple substitution, then the one single
    // substitution of glyph 4 that every other offset leads to.
    let multiple = be(&[2, 0, 1, 8, 1, 8 + 2 + 2 * copies, 1, 8, copies])
        .into_iter()
        .chain(be(&vec![2; usize::from(copies)]))
        .chain(be(&[1, 1, 2]))
        .collect::<Vec<u8>>();
    let first = 2 + 2 * u32::from(lookups);
    let shared = first + u32::try_from(multiple.len()).expect("small");
    let at = |offset: u32| u16::try_from(offset).expect("lookups within 64 KB");
    let single = |glyph: u16| be(&[1, 0, 1, 8, 1, 6, 0, 1, 1, glyph]);
    let size = u32::try_from(single(4).len()).expect("small");
    gsub.extend(be(&[lookups, at(first)]));
    for lookup in 0..unused {
        gsub.extend(be(&[at(shared + size * u32::from(lookup / 4_000))]));
    }
    gsub.extend(multiple);
    for group in 0..unused.div_ceil(4_000) {
        gsub.extend(single(4 + group));
    }
    gsub[6..8].copy_from_slice(&feature_list.to_be_bytes());
    gsub[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, b"GSUB", &gsub)
}

/// `font` with a `GSUB` table of the lookups `lookups`, of which the feature `ccmp` of its
/// `DFLT` script applies those of `applied`, in order; the others are for rules
/// ([`swaps_again`]).
pub(crate) fn with_lookups(font: Vec<u8>, lookups: &[Vec<u8>], applied: &[u16]) -> Vec<u8> {
    with_layout(font, (b"GSUB", b"ccmp"), lookups, applied)
}

/// `font` with a table `table` (`GSUB` or `GPOS`) as [`with_lookups`] makes it, for the
/// feature `feature`.
pub(crate) fn with_layout(
    font: Vec<u8>,
    (table, feature): (&[u8; 4], &[u8; 4]),
    lookups: &[Vec<u8>],
    applied: &[u16],
) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let small = |value: usize| u16::try_from(value).expect("within 64 KB");
    let mut layout = be(&[1, 0, 10, 0, 0]);
    layout.extend(be(&[1]));
    layout.extend(b"DFLT");
    layout.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    let feature_list = small(layout.len());
    layout.extend(be(&[1]));
    layout.extend(feature);
    layout.extend(be(&[8, 0, small(applied.len())]));
    layout.extend(be(applied));
    let lookup_list = small(layout.len());
    layout.extend(be(&[small(lookups.len())]));
    let mut offset = 2 + 2 * lookups.len();
    for lookup in lookups {
        layout.extend(be(&[small(offset)]));
        offset += lookup.len();
    }
    layout.extend(lookups.concat());
    layout[6..8].copy_from_slice(&feature_list.to_be_bytes());
    layout[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, table, &layout)
}

/// A lookup that turns glyph `from` into `copies` glyphs 3.
pub(crate) fn multiplies(from: u16, copies: u16) -> Vec<u8> {
    let mut lookup = vec![2, 0, 1, 8, 1, 8 + 2 + 2 * copies, 1, 8, copies];
    lookup.extend(vec![3; usize::from(copies)]);
    lookup.extend([1, 1, from]);
    lookup.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A lookup that turns glyph 3 into glyph 4 and glyph 4 into glyph 3.
pub(crate) fn swaps() -> Vec<u8> {
    [1u16, 0, 1, 8, 2, 10, 2, 4, 3, 1, 2, 3, 4]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect()
}

/// A lookup that joins `copies` glyphs 3 into glyph 2.
pub(crate) fn joins(copies: u16) -> Vec<u8> {
    let mut lookup = vec![4, 0, 1, 8, 1, 14 + 2 * copies, 1, 8, 1, 4, 2, copies];
    lookup.extend(vec![3; usize::from(copies) - 1]);
    lookup.extend([1, 1, 3]);
    lookup.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A lookup whose one rule, for glyph 3 or 4, applies lookup `other` to it `times` times.
pub(crate) fn swaps_again(other: u16, times: u16) -> Vec<u8> {
    let mut lookup = vec![5, 0, 1, 8, 3, 1, times, 8 + 4 * times];
    for _ in 0..times {
        lookup.extend([0, other]);
    }
    lookup.extend([1, 2, 3, 4]);
    lookup.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A lookup of a rule for each of `rules`: for the glyph it names first, a rule that applies
/// the lookup it names second to it as many times as it names third.
pub(crate) fn applies(rules: &[(u16, u16, u16)]) -> Vec<u8> {
    let count = u16::try_from(rules.len()).expect("few");
    let mut lookup = vec![5, 0, count];
    let mut at = 6 + 2 * count;
    for &(_, _, times) in rules {
        lookup.push(at);
        at += 8 + 4 * times + 6;
    }
    for &(glyph, other, times) in rules {
        lookup.extend([3, 1, times, 8 + 4 * times]);
        lookup.extend([0, other].repeat(usize::from(times)));
        lookup.extend([1, 1, glyph]);
    }
    lookup.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// `font` (the test font) with its glyph of `Á` (glyph 4) mapped from `letter` instead, as
/// [`with_period`] does, and a `GSUB` table whose `init`, `medi` and `fina` features turn
/// that glyph into glyphs 1, 2 and 3 by one single substitution each, for the script
/// `script` alone. For a letter that joins on both sides, of a script HarfRust shapes
/// with its joining shaper once the font has a script record for it (such as the
/// Mongolian letter A, U+1820, and `mong`), a run of the letter left to right is drawn
/// as glyph 1, then glyphs 2, then glyph 3, and the letter alone stays glyph 4.
/// `letter` must come after U+00B4 and before U+FFFF, to keep the `cmap` in order.
pub(crate) fn with_joining_letter(font: Vec<u8>, letter: u16, script: &[u8; 4]) -> Vec<u8> {
    let font = remapped(font, 3, 0xC1, letter);
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let mut gsub = be(&[1, 0, 10, 0, 0]);
    // Script list: `script`, whose default language system has features 0, 1 and 2.
    gsub.extend(be(&[1]));
    gsub.extend(script);
    gsub.extend(be(&[8, 4, 0, 0, 0xFFFF, 3, 0, 1, 2]));
    let feature_list = u16::try_from(gsub.len()).expect("small");
    // Feature list, in the order of tags: fina, init and medi, each 6 bytes long after
    // the 20 of the list's records, each with the lookup of its own index.
    gsub.extend(be(&[3]));
    for (index, tag) in [b"fina", b"init", b"medi"].into_iter().enumerate() {
        let index = u16::try_from(index).expect("small");
        gsub.extend(tag);
        gsub.extend(be(&[20 + 6 * index]));
    }
    for index in 0..3 {
        gsub.extend(be(&[0, 1, index]));
    }
    let lookup_list = u16::try_from(gsub.len()).expect("small");
    // Lookup list: three lookups of 20 bytes after its 8, each a single substitution of
    // glyph 4 by a delta: to 3 (fina), 1 (init) and 2 (medi).
    let single = |delta: i16| -> Vec<u8> {
        let mut lookup = be(&[1, 0, 1, 8, 1, 6]);
        lookup.extend(delta.to_be_bytes());
        lookup.extend(be(&[1, 1, 4]));
        lookup
    };
    gsub.extend(be(&[3, 8, 28, 48]));
    for delta in [-1, -3, -2] {
        gsub.extend(single(delta));
    }
    gsub[6..8].copy_from_slice(&feature_list.to_be_bytes());
    gsub[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, b"GSUB", &gsub)
}

/// `font` (the test font) with a `GSUB` table whose `liga` feature joins an `A` (glyph 2)
/// and an `Á` (glyph 4) into glyph `ligature`.
pub(crate) fn with_ligature(font: Vec<u8>, ligature: u16) -> Vec<u8> {
    ligature_of_a(font, 4, ligature)
}

/// As [`with_ligature`], but of two `A`s.
pub(crate) fn with_ligature_of_two(font: Vec<u8>, ligature: u16) -> Vec<u8> {
    ligature_of_a(font, 2, ligature)
}

/// `font` with a `GSUB` table of a `DFLT` script, the feature `liga` and one lookup, which
/// joins glyph 2 and glyph `second` into glyph `ligature`.
fn ligature_of_a(font: Vec<u8>, second: u16, ligature: u16) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let mut gsub = be(&[1, 0, 10, 30, 44]);
    gsub.extend(be(&[1]));
    gsub.extend(b"DFLT");
    gsub.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    gsub.extend(be(&[1]));
    gsub.extend(b"liga");
    gsub.extend(be(&[8, 0, 1, 0]));
    // One lookup of type 4 with one subtable: a coverage of glyph 2 and one set of one
    // ligature.
    gsub.extend(be(&[1, 4, 4, 0, 1, 8]));
    gsub.extend(be(&[1, 8, 1, 14, 1, 1, 2, 1, 4, ligature, 2, second]));
    with_table(font, b"GSUB", &gsub)
}

/// `font` (the test font) with a `GPOS` table whose `kern` feature moves an `A` (glyph 2)
/// after a space (glyph 1) `value` design units closer, by one pair adjustment: a script
/// list of `DFLT`, a feature list of `kern`, and one lookup of type 2. HarfRust marks the
/// `A` unsafe to break before, so that a line that ends at the space shapes the run on
/// each side of it again.
pub(crate) fn with_kerned_space(font: Vec<u8>, value: i16) -> Vec<u8> {
    let be = |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    // Offsets from the start of the table: header 10, script list at 10.
    let mut gpos = be(&[1, 0, 10, 0, 0]);
    // Script list: one record, DFLT, its script 8 bytes in; the script: its default
    // language system 4 bytes in, no others; the language system: feature 0 alone.
    gpos.extend(be(&[1]));
    gpos.extend(b"DFLT");
    gpos.extend(be(&[8, 4, 0, 0, 0xFFFF, 1, 0]));
    let feature_list = u16::try_from(gpos.len()).expect("small");
    // Feature list: one record, kern, its feature 8 bytes in; the feature: lookup 0.
    gpos.extend(be(&[1]));
    gpos.extend(b"kern");
    gpos.extend(be(&[8, 0, 1, 0]));
    let lookup_list = u16::try_from(gpos.len()).expect("small");
    // Lookup list: one lookup, 4 bytes in; the lookup: type 2, its subtable 8 bytes in;
    // the subtable: format 1, its coverage 18 bytes in, the first glyph's advance
    // adjusted, one pair set 12 bytes in, which pairs glyph 2 with the value; the
    // coverage: glyph 1.
    gpos.extend(be(&[1, 4, 2, 0, 1, 8]));
    gpos.extend(be(&[1, 18, 4, 0, 1, 12]));
    gpos.extend(be(&[1, 2]));
    gpos.extend(value.to_be_bytes());
    gpos.extend(be(&[1, 1, 1]));
    gpos[6..8].copy_from_slice(&feature_list.to_be_bytes());
    gpos[8..10].copy_from_slice(&lookup_list.to_be_bytes());
    with_table(font, b"GPOS", &gpos)
}

/// `font` marked italic in `OS/2` `fsSelection` and `head` `macStyle`.
pub(crate) fn italic(font: Vec<u8>) -> Vec<u8> {
    let at = table(&font, b"OS/2") + 62;
    let selection = (u16::from_be_bytes([font[at], font[at + 1]]) | 1) & !0x40;
    let font = patched(font, b"OS/2", 62, &selection.to_be_bytes());
    let at = table(&font, b"head") + 44;
    let style = u16::from_be_bytes([font[at], font[at + 1]]) | 2;
    patched(font, b"head", 44, &style.to_be_bytes())
}

/// `font` with a new `name` table whose family is "Test", followed by `copies` records
/// of 32768 bytes each that all point at one run of strings: from 32 copies on, the
/// strings the records to keep point at pass the 1 MiB that subsetting reads, and
/// `officewright-pdf` cannot embed the font.
#[cfg(feature = "pdf")]
pub(crate) fn with_name_copies(font: Vec<u8>, copies: u16) -> Vec<u8> {
    let mut font = font;
    font.resize(font.len().next_multiple_of(4), 0);
    let count = copies + 1;
    let mut name: Vec<u8> = [0u16, count, 6 + 12 * count]
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect();
    let mut record = |id: u16, length: u16, offset: u16| {
        for value in [3, 1, 0x0409, id, length, offset] {
            name.extend(u16::to_be_bytes(value));
        }
    };
    record(1, 8, 0);
    for _ in 0..copies {
        record(0, 32_768, 8);
    }
    name.extend("Test".encode_utf16().flat_map(u16::to_be_bytes));
    name.extend([0, b'A'].repeat(16_384));
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let entry = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&entry| &font[entry..entry + 4] == b"name")
        .expect("a name table");
    let offset = font.len() as u32;
    font[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
    font[entry + 12..entry + 16].copy_from_slice(&(name.len() as u32).to_be_bytes());
    font.extend(name);
    font
}

/// `font` with table `tag` added: its record in the directory, in the order of tags, and
/// the table at the end of the file. The tables after the directory move by the record's
/// 16 bytes.
pub(crate) fn with_table(font: Vec<u8>, tag: &[u8; 4], table: &[u8]) -> Vec<u8> {
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    let directory_end = 12 + 16 * tables;
    let mut records: Vec<[u8; 16]> = (0..tables)
        .map(|i| {
            let mut record: [u8; 16] = font[12 + 16 * i..28 + 16 * i].try_into().unwrap();
            let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) + 16;
            record[8..12].copy_from_slice(&offset.to_be_bytes());
            record
        })
        .collect();
    let mut body = font[directory_end..].to_vec();
    while (directory_end + 16 + body.len()) % 4 != 0 {
        body.push(0);
    }
    let mut record = [0; 16];
    record[..4].copy_from_slice(tag);
    record[8..12].copy_from_slice(&((directory_end + 16 + body.len()) as u32).to_be_bytes());
    record[12..16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    let at = records.partition_point(|other| other[..4] < tag[..]);
    records.insert(at, record);
    // The binary search fields of the header, for one more table.
    let count = tables + 1;
    let power = 1usize << count.ilog2();
    let mut font_out = font[..4].to_vec();
    for value in [
        count,
        16 * power,
        power.ilog2() as usize,
        16 * (count - power),
    ] {
        font_out.extend_from_slice(&(value as u16).to_be_bytes());
    }
    for record in &records {
        font_out.extend_from_slice(record);
    }
    font_out.extend_from_slice(&body);
    font_out.extend_from_slice(table);
    font_out
}

/// A font collection (`ttcf`) of `fonts`, each font's tables moved to where it starts.
pub(crate) fn collection(fonts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"ttcf".to_vec();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(fonts.len() as u32).to_be_bytes());
    let header = out.len() + 4 * fonts.len();
    let mut starts = Vec::new();
    let mut body = Vec::new();
    for font in fonts {
        let start = header + body.len();
        starts.push(start as u32);
        let mut font = font.clone();
        let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
        for i in 0..tables {
            let at = 12 + 16 * i + 8;
            let offset = u32::from_be_bytes(font[at..at + 4].try_into().unwrap()) + start as u32;
            font[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        }
        body.extend_from_slice(&font);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    for start in starts {
        out.extend_from_slice(&start.to_be_bytes());
    }
    out.extend_from_slice(&body);
    out
}

/// An EMF picture of `width` by `height` units that holds `records`: the type of each and
/// its numbers.
pub(crate) fn emf(width: i32, height: i32, records: &[(u32, &[i32])]) -> Vec<u8> {
    // The bounds in units and the frame in hundredths of a millimetre, on a device of 10
    // units a millimetre ([MS-EMF] 2.3.4.2).
    let mut header = vec![0, 0, width - 1, height - 1, 0, 0, width * 10, height * 10];
    header.extend([0x464D_4520, 0x1_0000, 0, 0, 0, 0, 0, 0]);
    header.extend([1000, 2000, 100, 200]);
    let end: (u32, &[i32]) = (14, &[0, 0, 0]);
    let mut file = Vec::new();
    for (kind, numbers) in [(1, &header[..])].iter().chain(records).chain([&end]) {
        file.extend(kind.to_le_bytes());
        file.extend((numbers.len() as u32 * 4 + 8).to_le_bytes());
        file.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
    }
    file
}
