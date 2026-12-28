//! Embedding real fonts: the OFL fonts in tests/fonts/ at the repository root, which keep
//! their own licenses (THIRD-PARTY-NOTICES.md), and officewright-font's minimal test
//! font. Neither is part of this crate, so this test is not in the published crate.
//!
//! The PDF files themselves are checked by external tools in tests/pdf-output.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use officewright_font::{
    FontBook, FontFace, FontRequest, FontResolver, ResolutionKind, SubsetBudget,
};
use officewright_pdf::{
    Compression, Document, EmbeddingNote, Error, Font, PageSize, Pt, StandardFont, text_to_pdf,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> TestResult<Vec<u8>> {
    Ok(std::fs::read(repository().join(path))?)
}

fn liberation_sans() -> TestResult<Vec<u8>> {
    read("tests/fonts/liberation/LiberationSans-Regular.ttf")
}

fn noto_sans() -> TestResult<Vec<u8>> {
    read("tests/fonts/noto/NotoSans-Regular.otf")
}

/// officewright-font's test font: 1000 units per em, space (glyph 1, 250 units wide),
/// `A` (glyph 2, 600), acute (glyph 3) and `Á` (glyph 4).
fn minimal() -> TestResult<Vec<u8>> {
    read("crates/officewright-font/tests/data/minimal.ttf")
}

/// A stream of a PDF file.
struct Stream {
    object: usize,
    dictionary: String,
    /// Where its data is in the file.
    range: std::ops::Range<usize>,
    /// The data, decompressed if it is Flate-compressed.
    data: Vec<u8>,
}

/// The streams of a PDF file this crate wrote.
fn streams(pdf: &[u8]) -> TestResult<Vec<Stream>> {
    let mut streams = Vec::new();
    let mut at = 0;
    while let Some(found) = pdf
        .get(at..)
        .and_then(|rest| rest.windows(8).position(|w| w == b"\nstream\n"))
    {
        let head = String::from_utf8_lossy(pdf.get(..at + found).ok_or("bad offset")?);
        let (before, dictionary) = head.rsplit_once(" 0 obj\n").ok_or("no object")?;
        let object = before
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .ok_or("no object number")?
            .parse()?;
        let (_, length) = dictionary.split_once("/Length ").ok_or("no /Length")?;
        let length: usize = length
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .ok_or("no length")?
            .parse()?;
        let start = at + found + 8;
        let data = pdf.get(start..start + length).ok_or("short stream")?;
        let data = if dictionary.contains("/Filter /FlateDecode") {
            miniz_oxide::inflate::decompress_to_vec_zlib(data).map_err(|err| format!("{err:?}"))?
        } else {
            data.to_vec()
        };
        streams.push(Stream {
            object,
            dictionary: dictionary.to_owned(),
            range: start..start + length,
            data,
        });
        at = start + length;
    }
    Ok(streams)
}

/// The PDF file of `doc` as text, with the data of every stream decompressed, so that
/// page content and ToUnicode maps can be read.
fn pdf_text(doc: &Document) -> TestResult<String> {
    let pdf = doc.to_bytes()?;
    let mut text = Vec::new();
    let mut at = 0;
    for stream in streams(&pdf)? {
        text.extend_from_slice(pdf.get(at..stream.range.start).ok_or("bad offset")?);
        text.extend_from_slice(&stream.data);
        at = stream.range.end;
    }
    text.extend_from_slice(pdf.get(at..).ok_or("bad offset")?);
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn one_line(font: &Font, text: &str) -> TestResult<Document> {
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), font, Pt(12.0), text)?;
    Ok(doc)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// Where table `tag` starts in a single font file.
fn table(font: &[u8], tag: &[u8; 4]) -> Option<usize> {
    let tables = usize::from(u16_at(font, 4)?);
    let record = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&record| font.get(record..record + 4) == Some(&tag[..]))?;
    usize::try_from(u32_at(font, record + 8)?).ok()
}

/// The font with `fsType` in its `OS/2` table set to `fs_type`.
fn with_fs_type(mut font: Vec<u8>, fs_type: u16) -> TestResult<Vec<u8>> {
    let os2 = table(&font, b"OS/2").ok_or("no OS/2 table")?;
    // Bits 8 and 9 count from version 2 of the table.
    assert!(u16_at(&font, os2).ok_or("short OS/2 table")? >= 2);
    font.get_mut(os2 + 8..os2 + 10)
        .ok_or("short OS/2 table")?
        .copy_from_slice(&fs_type.to_be_bytes());
    Ok(font)
}

/// The font with a `name` table whose only name is `postscript` as its PostScript name
/// (name ID 6), added at the end of the file in place of its own.
fn with_postscript_name(mut font: Vec<u8>, postscript: &str) -> TestResult<Vec<u8>> {
    let tables = usize::from(u16_at(&font, 4).ok_or("short font")?);
    let record = (0..tables)
        .map(|i| 12 + 16 * i)
        .find(|&record| font.get(record..record + 4) == Some(&b"name"[..]))
        .ok_or("no name table")?;
    let text: Vec<u8> = postscript
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    // Format 0, one record: Windows, Unicode BMP, US English, name ID 6, at offset 0 of
    // the strings, which start after the 6-byte header and the 12-byte record.
    let mut name = Vec::new();
    for value in [0, 1, 18, 3, 1, 0x0409, 6, u16::try_from(text.len())?, 0] {
        name.extend_from_slice(&u16::to_be_bytes(value));
    }
    name.extend_from_slice(&text);
    font.resize(font.len().next_multiple_of(4), 0);
    let offset = u32::try_from(font.len())?;
    let length = u32::try_from(name.len())?;
    font.extend_from_slice(&name);
    font.get_mut(record + 8..record + 16)
        .ok_or("short table directory")?
        .copy_from_slice(&[offset.to_be_bytes(), length.to_be_bytes()].concat());
    Ok(font)
}

/// The names of fonts in `pdf`, as written after `/BaseFont` and `/FontName`, without
/// their slash.
fn font_names(pdf: &str) -> Vec<&str> {
    pdf.split("/BaseFont /")
        .skip(1)
        .chain(pdf.split("/FontName /").skip(1))
        .filter_map(|rest| rest.split(' ').next())
        .collect()
}

/// A collection of the two test fonts, Liberation Sans then Noto Sans, built here
/// rather than committed.
fn collection() -> TestResult<Vec<u8>> {
    let fonts = [liberation_sans()?, noto_sans()?];
    let mut ttc = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
    let mut start = 12 + 4 * fonts.len();
    for font in &fonts {
        ttc.extend_from_slice(&u32::try_from(start)?.to_be_bytes());
        start += font.len();
    }
    for font in &fonts {
        let shift = u32::try_from(ttc.len())?;
        let mut font = font.clone();
        let tables = usize::from(u16_at(&font, 4).ok_or("short font")?);
        for record in 0..tables {
            let at = 12 + 16 * record + 8;
            let offset = u32_at(&font, at).ok_or("short table directory")? + shift;
            font.get_mut(at..at + 4)
                .ok_or("short table directory")?
                .copy_from_slice(&offset.to_be_bytes());
        }
        ttc.extend_from_slice(&font);
    }
    Ok(ttc)
}

/// The tables of a single font file, by tag.
fn tables_of(font: &[u8]) -> TestResult<BTreeMap<[u8; 4], Vec<u8>>> {
    let count = usize::from(u16_at(font, 4).ok_or("short font")?);
    let mut tables = BTreeMap::new();
    for record in (0..count).map(|i| 12 + 16 * i) {
        let tag = font
            .get(record..record + 4)
            .ok_or("short table directory")?;
        let offset = usize::try_from(u32_at(font, record + 8).ok_or("short table directory")?)?;
        let length = usize::try_from(u32_at(font, record + 12).ok_or("short table directory")?)?;
        let table = font.get(offset..offset + length).ok_or("short table")?;
        tables.insert(tag.try_into()?, table.to_vec());
    }
    Ok(tables)
}

/// A single font file of `tables`, in the order of their tags, as the table directory
/// lists them.
fn font_of(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> TestResult<Vec<u8>> {
    let count = u16::try_from(tables.len())?;
    let selector = u16::try_from(count.ilog2())?;
    let search = 16 << selector;
    // `OTTO` for CFF or CFF2 outlines, as such fonts start; 1.0 for TrueType outlines.
    let cff = !tables.contains_key(b"glyf")
        && (tables.contains_key(b"CFF ") || tables.contains_key(b"CFF2"));
    let version = if cff {
        u32::from_be_bytes(*b"OTTO")
    } else {
        0x0001_0000
    };
    let mut font = Bytes::default()
        .u32s(&[version])
        .u16s(&[count, search, selector, 16 * count - search])
        .0;
    let mut data = Vec::new();
    for (tag, table) in tables {
        let mut padded = table.clone();
        padded.resize(table.len().next_multiple_of(4), 0);
        let checksum = padded.chunks(4).try_fold(0u32, |sum, word| {
            Ok::<_, std::array::TryFromSliceError>(
                sum.wrapping_add(u32::from_be_bytes(word.try_into()?)),
            )
        })?;
        let offset = u32::try_from(12 + 16 * tables.len() + data.len())?;
        font.extend_from_slice(tag);
        font.extend_from_slice(
            &Bytes::default()
                .u32s(&[checksum, offset, u32::try_from(table.len())?])
                .0,
        );
        data.extend_from_slice(&padded);
    }
    font.extend_from_slice(&data);
    Ok(font)
}

/// The data of a font table, written field by field, big-endian.
#[derive(Default)]
struct Bytes(Vec<u8>);

impl Bytes {
    fn u8s(mut self, values: &[u8]) -> Self {
        self.0.extend_from_slice(values);
        self
    }

    fn u16s(mut self, values: &[u16]) -> Self {
        self.0
            .extend(values.iter().flat_map(|value| value.to_be_bytes()));
        self
    }

    fn u32s(mut self, values: &[u32]) -> Self {
        self.0
            .extend(values.iter().flat_map(|value| value.to_be_bytes()));
        self
    }
}

/// F2DOT14 coordinates of a variation axis: its top, halfway up and a quarter of the way.
const TOP: u16 = 0x4000;
const HALF: u16 = 0x2000;
const QUARTER: u16 = 0x1000;
/// The bottom of an axis, -1.0 in F2DOT14.
const BOTTOM: u16 = 0xC000;

/// An item variation store (OpenType `HVAR` and `MVAR`) with one region, the top of the
/// axis, and an item for each of `deltas`.
fn variation_store(deltas: &[u8]) -> TestResult<Vec<u8>> {
    let regions = Bytes::default().u16s(&[1, 1, 0, TOP, TOP]).0;
    let start = u32::try_from(12 + regions.len())?;
    Ok(Bytes::default()
        .u16s(&[1])
        .u32s(&[12])
        .u16s(&[1])
        .u32s(&[start])
        .u8s(&regions)
        // Each item one byte-sized delta for region 0.
        .u16s(&[u16::try_from(deltas.len())?, 0, 1, 0])
        .u8s(deltas)
        .0)
}

/// The `fvar` table of one axis, weight from 100 to 900, its default 400, and no named
/// instances. The axis is named by name ID 2, which the font has; the specification asks
/// for an ID of 256 or more, which no reader this test runs looks at.
fn weight_axis() -> Vec<u8> {
    Bytes::default()
        // Axes at 16, two reserved bytes, one axis of 20 bytes, no named instances.
        .u16s(&[1, 0, 16, 2, 1, 20, 0, 8])
        .u8s(b"wght")
        .u32s(&[100 << 16, 400 << 16, 900 << 16])
        // No flags; named by name ID 2.
        .u16s(&[0, 2])
        .0
}

/// minimal.ttf made a variable font with one axis, weight from 100 to 900, its default
/// 400 (`fvar`). At the top of the axis A's outline is 10 units further right (`gvar`),
/// A and Á are 20 units wider by `HVAR` (`gvar` leaves A's advance point where it is, so
/// a reader that takes advances from `gvar` alone keeps them) and the x-height is 10
/// units higher (`MVAR`);
/// `avar` maps halfway up the axis to a quarter of the way. A PDF shows the default
/// instance, which is minimal.ttf itself.
fn variable_minimal() -> TestResult<Vec<u8>> {
    let mut tables = tables_of(&minimal()?)?;
    let table = |tables: &BTreeMap<[u8; 4], Vec<u8>>, tag: &[u8; 4]| {
        tables.get(tag).cloned().ok_or(format!("no {tag:?} table"))
    };
    let glyphs = u16_at(&table(&tables, b"maxp")?, 4).ok_or("short maxp")?;
    // A, glyph 2, is a triangle: one contour that ends at point 2.
    let loca = table(&tables, b"loca")?;
    assert_eq!(u16_at(&table(&tables, b"head")?, 50), Some(1), "long loca");
    let a = usize::try_from(u32_at(&loca, 8).ok_or("short loca")?)?;
    let glyf = table(&tables, b"glyf")?;
    assert_eq!(
        (u16_at(&glyf, a), u16_at(&glyf, a + 10)),
        (Some(1), Some(2))
    );

    let fvar = weight_axis();
    let avar = Bytes::default()
        .u16s(&[1, 0, 0, 1, 4])
        .u16s(&[BOTTOM, BOTTOM, 0, 0, HALF, QUARTER, TOP, TOP])
        .0;
    // A's variation: one tuple, its data after the 6-byte header, peaking at the top of
    // the axis with point numbers of its own (0xA000). Its points are all seven, A's
    // three and the four phantom points; three move 10 units right.
    let deltas = Bytes::default()
        .u8s(&[0x00])
        .u8s(&[2, 10, 10, 10, 0x80 | 3])
        .u8s(&[0x80 | 6])
        .0;
    let mut variation = Bytes::default()
        .u16s(&[1, 4 + 6, u16::try_from(deltas.len())?, 0xA000, TOP])
        .u8s(&deltas)
        .0;
    variation.resize(variation.len().next_multiple_of(2), 0);
    // Offsets of each glyph's variation data, in units of two bytes: only A has any.
    let size = u16::try_from(variation.len() / 2)?;
    let offsets: Vec<u16> = (0..=glyphs)
        .map(|glyph| if glyph > 2 { size } else { 0 })
        .collect();
    let array = 20 + 2 * u32::try_from(offsets.len())?;
    let gvar = Bytes::default()
        // One axis, no shared tuples, short offsets.
        .u16s(&[1, 0, 1, 0])
        .u32s(&[array])
        .u16s(&[glyphs, 0])
        .u32s(&[array])
        .u16s(&offsets)
        .u8s(&variation)
        .0;
    let widths: Vec<u8> = (0..glyphs)
        .map(|glyph| if glyph == 2 || glyph == 4 { 20 } else { 0 })
        .collect();
    let hvar = Bytes::default()
        // The store at 20, and no mappings: glyph IDs are its items.
        .u16s(&[1, 0])
        .u32s(&[20, 0, 0, 0])
        .u8s(&variation_store(&widths)?)
        .0;
    let mvar = Bytes::default()
        // One 8-byte value record, the store at 20.
        .u16s(&[1, 0, 0, 8, 1, 20])
        .u8s(b"xhgt")
        .u16s(&[0, 0])
        .u8s(&variation_store(&[10])?)
        .0;
    for (tag, data) in [
        (b"fvar", fvar),
        (b"avar", avar),
        (b"gvar", gvar),
        (b"HVAR", hvar),
        (b"MVAR", mvar),
    ] {
        tables.insert(*tag, data);
    }
    font_of(&tables)
}

/// The CIDs of every `<...> Tj` string in `pdf`.
fn shown_cids(pdf: &str) -> Vec<Vec<u16>> {
    pdf.split('<')
        .filter_map(|piece| piece.split_once("> Tj"))
        .map(|(hex, _)| {
            hex.as_bytes()
                .chunks(4)
                .filter_map(|cid| u16::from_str_radix(std::str::from_utf8(cid).ok()?, 16).ok())
                .collect()
        })
        .collect()
}

#[test]
fn embeds_truetype_fonts_as_cid_fonts() -> TestResult {
    let font = Font::from_bytes(liberation_sans()?, 0)?;
    assert_eq!(font.name(), "LiberationSans");
    assert_eq!(font.embedding_notes(), []);
    let doc = one_line(&font, "Привет, мир")?;
    let pdf = pdf_text(&doc)?;
    for part in [
        "/Subtype /Type0",
        "/Encoding /Identity-H",
        "/Subtype /CIDFontType2",
        "/Registry (Adobe) /Ordering (Identity) /Supplement 0",
        "/CIDToGIDMap /Identity",
        "/FontFile2",
        "/ToUnicode",
    ] {
        assert!(pdf.contains(part), "no {part}");
    }
    // A subset's name has a tag of six capitals.
    let (_, name) = pdf.split_once("/BaseFont /").ok_or("no BaseFont")?;
    let (tag, rest) = name.split_once('+').ok_or("no subset tag")?;
    assert!(
        tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()),
        "{tag}"
    );
    assert!(rest.starts_with("LiberationSans "), "{rest}");
    // Eleven characters, nine different glyphs (и and р twice).
    assert!(pdf.contains("9 beginbfchar"), "{pdf}");
    // The font program is compressed, and as a TrueType font program it gives its
    // length again, uncompressed (ISO 32000-1, Table 127). It decompresses to the
    // program of an uncompressed file, a font of its own.
    let program = |doc: &Document| -> TestResult<(String, Vec<u8>)> {
        let program = streams(&doc.to_bytes()?)?
            .into_iter()
            .find(|stream| stream.object == 8)
            .ok_or("no font program")?;
        Ok((program.dictionary, program.data))
    };
    let (dictionary, compressed) = program(&doc)?;
    assert!(dictionary.contains("/Filter /FlateDecode"), "{dictionary}");
    assert!(
        dictionary.ends_with(&format!(" /Length1 {} >>", compressed.len())),
        "{dictionary}"
    );
    let mut plain = doc.clone();
    plain.set_compression(Compression::None);
    let (dictionary, uncompressed) = program(&plain)?;
    assert!(!dictionary.contains("/Filter"), "{dictionary}");
    assert_eq!(compressed, uncompressed);
    FontFace::from_bytes(compressed, 0)?;
    // Without characters that share a glyph, the file is PDF 1.4.
    assert!(pdf.starts_with("%PDF-1.4\n"));
    Ok(())
}

#[test]
fn a_subset_tag_tells_glyph_sets_and_fonts_apart() -> TestResult {
    let tag = |data: Vec<u8>, text: &str| -> TestResult<String> {
        let pdf = pdf_text(&one_line(&Font::from_bytes(data, 0)?, text)?)?;
        let (_, name) = pdf.split_once("/BaseFont /").ok_or("no BaseFont")?;
        Ok(name.get(..6).ok_or("short name")?.to_owned())
    };
    let ab = tag(liberation_sans()?, "АБ")?;
    assert_eq!(ab, tag(liberation_sans()?, "АБ")?);
    assert_ne!(ab, tag(liberation_sans()?, "АВ")?);
    // The same glyphs numbered in another order, the order they are first shown in, are
    // another subset.
    assert_ne!(ab, tag(liberation_sans()?, "БА")?);
    // Another font with the same name and glyph IDs: Liberation Sans with another
    // advance width for А (its hmtx entry, an advance and a side bearing per glyph).
    let mut other = liberation_sans()?;
    let a = FontFace::from_bytes(liberation_sans()?, 0)?
        .glyph_id('А')
        .ok_or("no А")?;
    let hmtx = table(&other, b"hmtx").ok_or("no hmtx table")?;
    let advance = hmtx + 4 * usize::from(a.to_u16());
    other
        .get_mut(advance..advance + 2)
        .ok_or("short hmtx table")?
        .copy_from_slice(&1000u16.to_be_bytes());
    assert_ne!(ab, tag(other, "АБ")?);
    Ok(())
}

#[test]
fn widths_and_metrics_are_the_fonts_own() -> TestResult {
    let face = FontFace::from_bytes(liberation_sans()?, 0)?;
    let text = "AWЖ.";
    let pdf = pdf_text(&one_line(&Font::from_face(face.clone())?, text)?)?;
    // The subset numbers the glyphs from 1 in the order they are first shown in, and /W
    // gives their advances in 1/1000 em: Liberation Sans has 2048 units per em.
    let glyphs: Vec<_> = text
        .chars()
        .map(|ch| face.glyph_id(ch).ok_or("no glyph"))
        .collect::<Result<_, _>>()?;
    let (_, widths) = pdf.split_once("/W [1 [").ok_or("no /W")?;
    let (widths, _) = widths.split_once("]]").ok_or("no end of /W")?;
    let widths: Vec<f64> = widths
        .split(' ')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    assert_eq!(widths.len(), glyphs.len());
    for (width, glyph) in widths.iter().zip(&glyphs) {
        let advance = f64::from(face.advance_width(*glyph).ok_or("no advance")?);
        assert!(
            (width - advance * 1000.0 / 2048.0).abs() < 0.0001,
            "{width} {advance}"
        );
    }
    // The descriptor's metrics, also in 1/1000 em: the head table's bounding box
    // (-1114, -621, 2666, 2007), the hhea ascender (1854), and as Word writes them, the
    // OS/2 typographic descender (-431) and the typographic ascender as the cap height
    // (1491).
    assert!(
        pdf.contains(
            "/Flags 4 /FontBBox [-543.9453 -303.2227 1301.7578 979.9805] /ItalicAngle 0 \
             /Ascent 905.2734 /Descent -210.4492 /CapHeight 728.0273 /StemV 88"
        ),
        "{pdf}"
    );
    Ok(())
}

/// The ascent, descent and cap height of the font descriptor of `font` in a PDF.
fn descriptor_metrics(font: &Font) -> TestResult<String> {
    let pdf = pdf_text(&one_line(font, "Ab")?)?;
    let (_, rest) = pdf.split_once("/Ascent ").ok_or("no /Ascent")?;
    let (metrics, _) = rest.split_once(" /StemV").ok_or("no /StemV")?;
    Ok(format!("/Ascent {metrics}"))
}

/// `font` with `USE_TYPO_METRICS` (bit 7 of `fsSelection` in `OS/2`) set.
fn with_use_typo_metrics(mut font: Vec<u8>) -> TestResult<Vec<u8>> {
    let offset = table(&font, b"OS/2").ok_or("no OS/2")?;
    let selection = font.get_mut(offset + 62..offset + 64).ok_or("short OS/2")?;
    let value = u16::from_be_bytes(selection.try_into()?) | 0x80;
    selection.copy_from_slice(&value.to_be_bytes());
    Ok(font)
}

#[test]
fn the_descriptor_gives_the_ascent_word_gives() -> TestResult {
    // Carlito embedded as itself: its Windows ascent (= hhea, 1950 of 2048), and its
    // typographic descent and ascent (-512, 1536) as descent and cap height, as Word
    // writes Carlito in the `-open` references (word boxes as tall as 1950 + 512).
    let carlito = read("tests/fonts/carlito/Carlito-Regular.ttf")?;
    let face = FontFace::from_bytes(carlito.clone(), 0)?;
    assert_eq!(
        descriptor_metrics(&Font::from_face(face.clone())?)?,
        "/Ascent 952.1484 /Descent -250 /CapHeight 750"
    );
    // Standing in for a font Word writes with its typographic ascent, Carlito takes its
    // own typographic ascent.
    assert_eq!(
        descriptor_metrics(&Font::from_face_with_typographic_ascent(face)?)?,
        "/Ascent 750 /Descent -250 /CapHeight 750"
    );
    // Resolved for Calibri, which the book lacks, Carlito is that substitute; resolved
    // for itself, it is not.
    let mut book = FontBook::new();
    book.add_bytes(carlito, officewright_font::FontOrigin::Document)?;
    let mut resolver = FontResolver::new(&book);
    let calibri = Font::resolve(&mut resolver, &FontRequest::new("Calibri"))?;
    assert_eq!(
        descriptor_metrics(&calibri)?,
        "/Ascent 750 /Descent -250 /CapHeight 750"
    );
    let itself = Font::resolve(&mut resolver, &FontRequest::new("Carlito"))?;
    assert_eq!(
        descriptor_metrics(&itself)?,
        "/Ascent 952.1484 /Descent -250 /CapHeight 750"
    );
    // A font that sets USE_TYPO_METRICS has its typographic ascent (Liberation Sans:
    // 1491 of 2048, where its hhea ascender is 1854).
    let flagged = with_use_typo_metrics(liberation_sans()?)?;
    assert_eq!(
        descriptor_metrics(&Font::from_bytes(flagged, 0)?)?,
        "/Ascent 728.0273 /Descent -210.4492 /CapHeight 728.0273"
    );
    // A font whose typographic metrics are left at zero has its hhea descent and OS/2
    // cap height (Liberation Sans: -434 and 1409).
    let mut unset = liberation_sans()?;
    let offset = table(&unset, b"OS/2").ok_or("no OS/2")?;
    unset
        .get_mut(offset + 68..offset + 74)
        .ok_or("short OS/2")?
        .fill(0);
    assert_eq!(
        descriptor_metrics(&Font::from_bytes(unset, 0)?)?,
        "/Ascent 905.2734 /Descent -211.9141 /CapHeight 687.9883"
    );
    Ok(())
}

#[test]
fn a_face_as_itself_and_as_a_substitute_are_two_fonts() -> TestResult {
    // Carlito drawn as itself and for Calibri in one document: two PDF fonts, each with
    // its own descriptor, not one with the descriptor of whichever came first.
    let face = FontFace::from_bytes(read("tests/fonts/carlito/Carlito-Regular.ttf")?, 0)?;
    let itself = Font::from_face(face.clone())?;
    let substitute = Font::from_face_with_typographic_ascent(face)?;
    assert_ne!(itself, substitute);
    let mut doc = Document::new();
    for font in [&itself, &substitute] {
        doc.add_page(PageSize::A4)?
            .add_text(Pt(72.0), Pt(700.0), font, Pt(12.0), "Ab")?;
    }
    let pdf = pdf_text(&doc)?;
    assert!(pdf.contains("/Ascent 952.1484"), "{pdf}");
    assert!(pdf.contains("/Ascent 750"), "{pdf}");
    // Two subsets of the same glyphs, with two names (ISO 32000-1, 9.6.4).
    let names: std::collections::BTreeSet<&str> = pdf
        .split("/BaseFont /")
        .skip(1)
        .filter_map(|rest| rest.split([' ', '\n', '/', '>']).next())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    Ok(())
}

#[test]
fn embeds_cff_fonts_as_cid_font_type_0() -> TestResult {
    let font = Font::from_bytes(noto_sans()?, 0)?;
    assert_eq!(font.name(), "NotoSans-Regular");
    let pdf = pdf_text(&one_line(&font, "Καλημέρα")?)?;
    for part in [
        "/Subtype /CIDFontType0 ",
        "/FontFile3",
        "/Subtype /CIDFontType0C",
        "+NotoSans-Regular-Identity-H /Encoding /Identity-H",
    ] {
        assert!(pdf.contains(part), "no {part}");
    }
    assert!(!pdf.contains("/CIDToGIDMap"));
    Ok(())
}

#[test]
fn embeds_a_face_of_a_collection() -> TestResult {
    let noto = Font::from_bytes(collection()?, 1)?;
    assert_eq!(noto.name(), "NotoSans-Regular");
    assert!(pdf_text(&one_line(&noto, "Ж")?)?.contains("/CIDFontType0C"));
    Ok(())
}

#[test]
fn text_width_uses_the_embedded_fonts_advances() -> TestResult {
    // minimal.ttf's A is 600/1000 em wide, Helvetica's 667/1000.
    let font = Font::from_bytes(minimal()?, 0)?;
    assert_eq!(font.text_width("AAA", Pt(10.0))?, Pt(18.0));
    let helvetica = Font::standard(StandardFont::Helvetica);
    assert_eq!(helvetica.text_width("AAA", Pt(10.0))?, Pt(20.01));

    // Noto Sans's widths, each glyph's advance read from its hmtx table.
    let face = FontFace::from_bytes(noto_sans()?, 0)?;
    let text = "Wide Жж Ωω";
    let mut units = 0;
    for ch in text.chars() {
        let glyph = face.glyph_id(ch).ok_or("no glyph")?;
        units += u32::from(face.advance_width(glyph).ok_or("no advance")?);
    }
    let expected = f64::from(units) * 12.0 / f64::from(face.units_per_em());
    let noto = Font::from_face(face)?;
    let width = noto.text_width(text, Pt(12.0))?;
    assert!((width.0 - expected).abs() < 1e-9, "{width:?} != {expected}");
    assert_ne!(
        noto.text_width("Wide", Pt(12.0))?,
        helvetica.text_width("Wide", Pt(12.0))?
    );
    Ok(())
}

#[test]
fn text_to_pdf_wraps_with_the_embedded_fonts_advances() -> TestResult {
    // An A4 line is 595.28 - 2 × 72 = 451.28 pt wide. At 10 pt minimal.ttf's A is 6 pt
    // wide, so 75 fit on a line; Helvetica's is 6.67 pt, which would give 67.
    let font = Font::from_bytes(minimal()?, 0)?;
    let doc = text_to_pdf(&"A".repeat(100), PageSize::A4, &font, Pt(10.0))?;
    let lines: Vec<usize> = shown_cids(&pdf_text(&doc)?).iter().map(Vec::len).collect();
    assert_eq!(lines, [75, 25]);

    // Wrapping at spaces measures the space's own width too: "A " is 6 + 2.5 pt, so 53
    // words fit (53 × 8.5 - 2.5 = 448 pt); with Helvetica's 6.67 + 2.78 pt only 47 would.
    let words = "A ".repeat(60);
    let doc = text_to_pdf(words.trim_end(), PageSize::A4, &font, Pt(10.0))?;
    let lines: Vec<usize> = shown_cids(&pdf_text(&doc)?).iter().map(Vec::len).collect();
    assert_eq!(lines, [53 * 2 - 1, 7 * 2 - 1]);
    Ok(())
}

#[test]
fn embeds_each_font_once_with_the_glyphs_of_every_page() -> TestResult {
    let liberation = Font::from_bytes(liberation_sans()?, 0)?;
    // The same data loaded again is the same font.
    let again = Font::from_bytes(liberation_sans()?, 0)?;
    assert_eq!(liberation, again);
    let helvetica = Font::standard(StandardFont::Helvetica);
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &liberation, Pt(12.0), "аб")?;
    let page = doc.add_page(PageSize::A4)?;
    page.add_text(Pt(72.0), Pt(700.0), &helvetica, Pt(12.0), "Latin")?;
    page.add_text(Pt(72.0), Pt(680.0), &again, Pt(12.0), "бв")?;
    let pdf = pdf_text(&doc)?;
    assert_eq!(pdf.matches("/Subtype /Type0").count(), 1);
    assert_eq!(pdf.matches("/BaseFont /Helvetica").count(), 1);
    // а, б and в: the subset has the glyphs of both pages.
    assert!(pdf.contains("3 beginbfchar"), "{pdf}");
    // The second page uses both fonts.
    assert!(pdf.contains("/Font << /F1 4 0 R /F2 3 0 R >>"), "{pdf}");
    Ok(())
}

/// The CIDs every page of `pdf` shows, page after page, and the subset font program of
/// its one embedded TrueType font.
fn cids_and_program(pdf: &[u8]) -> TestResult<(Vec<Vec<Vec<u16>>>, FontFace)> {
    let streams = streams(pdf)?;
    let pages = streams
        .iter()
        .filter(|stream| stream.dictionary.starts_with("<< /Length"))
        .filter(|stream| !stream.dictionary.contains("/Length1"))
        .filter(|stream| !String::from_utf8_lossy(&stream.data).contains("begincmap"))
        .map(|stream| shown_cids(&String::from_utf8_lossy(&stream.data)))
        .collect();
    let program = streams
        .into_iter()
        .find(|stream| stream.dictionary.contains("/Length1"))
        .ok_or("no font program")?;
    Ok((pages, FontFace::from_bytes(program.data, 0)?))
}

#[test]
fn numbers_glyphs_in_the_order_they_are_drawn_across_pages() -> TestResult {
    let face = FontFace::from_bytes(liberation_sans()?, 0)?;
    let font = Font::from_face(face.clone())?;
    // By glyph ID the order is ., W, i, m; drawn, it is m, W, i, ., the last two on the
    // second page and back on the first.
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "mW")?;
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "iW")?;
    doc.page_mut(0)
        .ok_or("no first page")?
        .add_text(Pt(72.0), Pt(680.0), &font, Pt(12.0), ".m")?;
    let pdf = doc.to_bytes()?;
    let (pages, subset) = cids_and_program(&pdf)?;
    assert_eq!(pages, [vec![vec![1, 2], vec![4, 1]], vec![vec![3, 2]]]);
    // Each CID is the glyph it was drawn for: the four have different advances.
    for (cid, ch) in (1..).zip(['m', 'W', 'i', '.']) {
        let glyph = face.glyph_id(ch).ok_or("no glyph")?;
        assert_eq!(
            subset.advance_width(officewright_font::GlyphId::new(cid)),
            face.advance_width(glyph),
            "{ch}"
        );
    }
    let text = pdf_text(&doc)?;
    assert!(
        text.contains(
            "4 beginbfchar\n<0001> <006D>\n<0002> <0057>\n<0003> <0069>\n<0004> <002E>\nendbfchar"
        ),
        "{text}"
    );
    assert!(
        text.contains("/W [1 [833.0078 943.8477 222.168 277.832]]"),
        "{text}"
    );
    Ok(())
}

#[test]
fn writes_the_page_being_drawn_as_far_as_it_is_drawn() -> TestResult {
    let font = Font::from_bytes(liberation_sans()?, 0)?;
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "Wm")?;
    // Written while the page is still being drawn, and again: writing changes nothing.
    let first = doc.to_bytes()?;
    assert_eq!(doc.to_bytes()?, first);
    let (pages, _) = cids_and_program(&first)?;
    assert_eq!(pages, [vec![vec![1, 2]]]);
    // Drawing goes on where it was, with the CIDs given before.
    doc.page_mut(0)
        .ok_or("no page")?
        .add_text(Pt(72.0), Pt(680.0), &font, Pt(12.0), "im")?;
    let (pages, _) = cids_and_program(&doc.to_bytes()?)?;
    assert_eq!(pages, [vec![vec![1, 2], vec![3, 2]]]);
    // A copy goes on by itself.
    let mut copy = doc.clone();
    copy.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), ".")?;
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "W")?;
    let (pages, _) = cids_and_program(&copy.to_bytes()?)?;
    assert_eq!(pages, [vec![vec![1, 2], vec![3, 2]], vec![vec![4]]]);
    let (pages, _) = cids_and_program(&doc.to_bytes()?)?;
    assert_eq!(pages, [vec![vec![1, 2], vec![3, 2]], vec![vec![1]]]);
    Ok(())
}

#[test]
fn refuses_a_page_another_document_encoded() -> TestResult {
    let font = Font::from_bytes(liberation_sans()?, 0)?;
    // In `a`, A, B and C are CIDs 1, 2 and 3; in `b`, C, B and A. Adding a page encodes
    // the one before.
    let mut a = Document::new();
    a.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "ABC")?;
    a.add_page(PageSize::A4)?;
    let mut b = Document::new();
    b.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "CBA")?;
    b.add_page(PageSize::A4)?;
    let copied = a.page_mut(0).ok_or("no page")?.clone();
    *b.page_mut(1).ok_or("no page")? = copied;
    assert!(matches!(b.to_bytes(), Err(Error::ForeignPage { page: 1 })));
    // Swapped into a document that never used the font, the page is refused there; the
    // page without text swapped out into `a` is written there as it is.
    let mut c = Document::new();
    c.add_page(PageSize::A4)?;
    std::mem::swap(
        a.page_mut(0).ok_or("no page")?,
        c.page_mut(0).ok_or("no page")?,
    );
    assert!(matches!(c.to_bytes(), Err(Error::ForeignPage { page: 0 })));
    a.to_bytes()?;
    // A page whose text is not encoded yet goes into another document as it is.
    let mut d = Document::new();
    d.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "AB")?;
    let mut e = Document::new();
    e.add_page(PageSize::A4)?;
    std::mem::swap(
        d.page_mut(0).ok_or("no page")?,
        e.page_mut(0).ok_or("no page")?,
    );
    let (pages, _) = cids_and_program(&e.to_bytes()?)?;
    assert_eq!(pages, [vec![vec![1, 2]]]);
    // A copy of a page within its own document, and of a whole document, are fine.
    let copied = a.page_mut(1).ok_or("no page")?.clone();
    *a.add_page(PageSize::A4)? = copied;
    a.clone().to_bytes()?;
    Ok(())
}

#[test]
fn a_page_keeps_the_codes_of_the_document_that_encoded_it() -> TestResult {
    use officewright_pdf::{Color, GraphicsPath};
    let font = Font::from_bytes(liberation_sans()?, 0)?;
    let text = |doc: &mut Document, index: usize, y: f64, text: &str| -> TestResult {
        doc.page_mut(index)
            .ok_or("no page")?
            .add_text(Pt(72.0), Pt(y), &font, Pt(12.0), text)?;
        Ok(())
    };
    // A clone of a document whose page is encoded writes that page as its own.
    let mut a = Document::new();
    a.add_page(PageSize::A4)?;
    text(&mut a, 0, 700.0, "ABC")?;
    a.add_page(PageSize::A4)?;
    let mut clone = a.clone();
    let (pages, _) = cids_and_program(&clone.to_bytes()?)?;
    assert_eq!(pages, [vec![vec![1, 2, 3]], vec![]]);
    // The two go on by themselves, each giving its next glyph CID 4: a page one encodes
    // is refused by the other.
    text(&mut a, 1, 700.0, "D")?;
    a.add_page(PageSize::A4)?;
    text(&mut clone, 1, 700.0, "E")?;
    clone.add_page(PageSize::A4)?;
    std::mem::swap(
        a.page_mut(1).ok_or("no page")?,
        clone.page_mut(1).ok_or("no page")?,
    );
    assert!(matches!(a.to_bytes(), Err(Error::ForeignPage { page: 1 })));
    assert!(matches!(
        clone.to_bytes(),
        Err(Error::ForeignPage { page: 1 })
    ));
    std::mem::swap(
        a.page_mut(1).ok_or("no page")?,
        clone.page_mut(1).ok_or("no page")?,
    );
    // A page that goes into another document and back, drawn on there, is encoded by the
    // document whose codes its text uses: what was drawn elsewhere stays as drawn, and the
    // other document refuses it.
    let mut b = Document::new();
    b.add_page(PageSize::A4)?;
    text(&mut b, 0, 700.0, "CBA")?;
    b.add_page(PageSize::A4)?;
    std::mem::swap(
        a.page_mut(0).ok_or("no page")?,
        b.page_mut(1).ok_or("no page")?,
    );
    text(&mut b, 1, 600.0, "A")?;
    b.page_mut(0);
    assert!(matches!(b.to_bytes(), Err(Error::ForeignPage { page: 1 })));
    // A clone of `b` takes its own pages over, not the page `a` encoded.
    assert!(matches!(
        b.clone().to_bytes(),
        Err(Error::ForeignPage { page: 1 })
    ));
    std::mem::swap(
        a.page_mut(0).ok_or("no page")?,
        b.page_mut(1).ok_or("no page")?,
    );
    let (pages, _) = cids_and_program(&a.to_bytes()?)?;
    assert_eq!(pages[0], [vec![1, 2, 3], vec![1]]);
    // A page with only a path and text in a standard font goes anywhere.
    let mut c = Document::new();
    let page = c.add_page(PageSize::A4)?;
    page.fill_path(
        &GraphicsPath::rect(Pt(72.0), Pt(72.0), Pt(10.0), Pt(10.0)),
        Color::BLACK,
    )?;
    page.add_text(
        Pt(72.0),
        Pt(700.0),
        &Font::standard(StandardFont::Helvetica),
        Pt(12.0),
        "Hi",
    )?;
    c.add_page(PageSize::A4)?;
    // So does such a page of a clone.
    for mut from in [c.clone(), c] {
        let mut d = Document::new();
        d.add_page(PageSize::A4)?;
        *d.page_mut(0).ok_or("no page")? = from.page_mut(0).ok_or("no page")?.clone();
        assert!(pdf_text(&d)?.contains("(Hi) Tj"));
    }
    Ok(())
}

/// minimal.ttf with Á and ´ mapped to the glyph of A, as fonts do for look-alike
/// characters (Arial maps Latin Ə and Cyrillic Ә to one glyph). Its cmap has one segment
/// per character, and idDelta is the glyph minus the character.
fn shared_glyph_font() -> TestResult<Font> {
    let deltas = |accent: u16, acute: u16| -> Vec<u8> {
        [(0x20u16, 1u16), (0x41, 2), (0xB4, accent), (0xC1, acute)]
            .iter()
            .flat_map(|&(code, glyph)| glyph.wrapping_sub(code).to_be_bytes())
            .collect()
    };
    let (from, to) = (deltas(3, 4), deltas(2, 2));
    let mut data = minimal()?;
    let at = data
        .windows(from.len())
        .position(|window| window == from)
        .ok_or("no cmap deltas")?;
    data.get_mut(at..at + to.len())
        .ok_or("short cmap")?
        .copy_from_slice(&to);
    Ok(Font::from_bytes(data, 0)?)
}

#[test]
fn a_shared_glyph_keeps_each_character_for_text_extraction() -> TestResult {
    let font = shared_glyph_font()?;
    let pdf = pdf_text(&one_line(&font, "AÁA")?)?;
    // Replacement text in marked content is a PDF 1.5 feature.
    assert!(pdf.starts_with("%PDF-1.5\n"));
    // One glyph: the ToUnicode map gives the character it showed first, A, and Á is
    // shown in a span with its own ActualText.
    assert!(
        pdf.contains("1 beginbfchar\n<0001> <0041>\nendbfchar"),
        "{pdf}"
    );
    assert!(
        pdf.contains("<0001> Tj\n/Span << /ActualText <FEFF00C1> >> BDC <0001> Tj EMC\n<0001> Tj"),
        "{pdf}"
    );
    Ok(())
}

#[test]
fn replacement_text_on_an_earlier_page_makes_the_file_pdf_15() -> TestResult {
    let font = shared_glyph_font()?;
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "AÁ")?;
    // The first page is encoded when the second is added; its replacement text still
    // decides the version.
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "A")?;
    let pdf = doc.to_bytes()?;
    assert!(pdf.starts_with(b"%PDF-1.5\n"));
    assert!(String::from_utf8_lossy(&pdf).contains("/ActualText"));
    Ok(())
}

#[test]
fn writes_nothing_when_a_font_cannot_be_reduced() -> TestResult {
    let font = Font::from_bytes(noto_sans()?, 0)?;
    let mut doc = one_line(&font, "Noto")?;
    // Reducing CFF outlines reads charstrings, and a budget of nothing allows none.
    doc.set_subset_budget(0);
    let mut out = Vec::new();
    let err = doc.write_to(&mut out).unwrap_err();
    assert!(matches!(err, Error::Embed { .. }), "{err:?}");
    assert!(out.is_empty(), "{} bytes were written", out.len());
    Ok(())
}

#[test]
fn shows_long_text_with_strings_readers_handle() -> TestResult {
    // 40,001 characters shown with their glyphs' own mappings, then 20,000 with
    // replacement text: more than the 32,767 bytes of a string in PDF 1.5. Neither part
    // repeats every 16,382 characters, so a piece out of place shows.
    let font = shared_glyph_font()?;
    let mapped: String = "AA ".chars().cycle().take(40_001).collect();
    let replaced: String = "Á´´".chars().cycle().take(20_000).collect();
    let pdf = pdf_text(&one_line(&font, &format!("{mapped}{replaced}"))?)?;
    let (_, content) = pdf.split_once("BT\n").ok_or("no text object")?;
    let (content, _) = content.split_once("\nET").ok_or("no end of text")?;
    // The hexadecimal digits of a string.
    let digits = |string: &str| -> TestResult<String> {
        let (_, rest) = string.split_once('<').ok_or("no string")?;
        let (digits, _) = rest.split_once('>').ok_or("no end of string")?;
        Ok(digits.to_owned())
    };
    // The CIDs of the Tj strings, and the replacement text, as written.
    let (mut shown, mut actual) = (Vec::new(), Vec::new());
    for line in content.lines().skip(2) {
        let cids = match line.split_once("/ActualText ") {
            Some((_, span)) => {
                actual.push(digits(span)?);
                let (_, cids) = span.split_once(">> BDC ").ok_or("no BDC")?;
                digits(cids)?
            }
            None => digits(line)?,
        };
        shown.push(cids);
    }
    // Pieces of 16,382 characters: the CIDs take 32,764 bytes, the replacement text
    // 32,766 with its byte order mark.
    let bytes = |strings: &[String]| strings.iter().map(|s| s.len() / 2).collect::<Vec<_>>();
    assert_eq!(bytes(&shown), [32764, 32764, 14474, 32764, 7236]);
    assert_eq!(bytes(&actual), [32766, 7238]);
    // Together the strings show the text in order: A and the accented characters share
    // a glyph, the space has its own.
    let all = shown.concat();
    let (a, space) = (all.get(..4).ok_or("short")?, all.get(8..12).ok_or("short")?);
    assert_ne!(a, space);
    let cid = |ch: char| if ch == ' ' { space } else { a };
    let expected: String = mapped.chars().chain(replaced.chars()).map(cid).collect();
    assert!(all == expected, "the CIDs differ from the text's");
    let text: String = actual
        .iter()
        .map(|units| units.strip_prefix("FEFF").ok_or("no byte order mark"))
        .collect::<Result<_, _>>()?;
    let expected: String = replaced
        .encode_utf16()
        .map(|u| format!("{u:04X}"))
        .collect();
    assert!(
        text == expected,
        "the replacement text differs from the text"
    );
    Ok(())
}

#[test]
fn refuses_characters_an_embedded_font_cannot_show() -> TestResult {
    let font = Font::from_bytes(liberation_sans()?, 0)?;
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    let cases = [
        (
            "ok שלום",
            "character U+05E9 'ש' at byte 3 is in the Hebrew script, which needs shaping or \
             right-to-left layout; that is not supported yet",
        ),
        (
            "a\u{202E}b",
            "character U+202E '\\u{202e}' at byte 1 is a bidirectional formatting character, \
             and right-to-left layout is not supported yet",
        ),
        (
            "a\tb",
            "character U+0009 '\\t' at byte 1 is a control character",
        ),
        (
            "Ж\u{1100}",
            "character U+1100 'ᄀ' at byte 2 is a conjoining Hangul jamo; only precomposed \
             Hangul syllables can be drawn without shaping",
        ),
        (
            "\u{E000}",
            "character U+E000 '\\u{e000}' at byte 0 is unassigned or for private use",
        ),
        (
            "Ж漢",
            "font LiberationSans has no glyph for character U+6F22 '漢' at byte 2",
        ),
    ];
    for (text, message) in cases {
        let err = page
            .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), text)
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::UnsupportedCharacter { .. } | Error::MissingGlyph { .. }
            ),
            "{err:?}"
        );
        assert_eq!(err.to_string(), message);
        assert!(matches!(
            officewright_core::Error::from(err),
            officewright_core::Error::Unsupported(_)
        ));
        let err = font.text_width(text, Pt(10.0)).unwrap_err();
        assert_eq!(err.to_string(), message);
    }
    // Nothing was added: the page uses no font.
    assert!(!pdf_text(&doc)?.contains("/Font"));
    Ok(())
}

#[test]
fn follows_the_fonts_embedding_license() -> TestResult {
    for fs_type in [0x0002, 0x0202, 0x0200] {
        let err = Font::from_bytes(with_fs_type(liberation_sans()?, fs_type)?, 0).unwrap_err();
        let message = if fs_type == 0x0200 {
            "the license of font LiberationSans allows embedding only its bitmaps, not its \
             outlines"
        } else {
            "the license of font LiberationSans does not allow embedding it"
        };
        assert!(
            matches!(err, Error::EmbeddingNotAllowed { .. }),
            "{fs_type:#06x}: {err:?}"
        );
        assert_eq!(err.to_string(), message, "{fs_type:#06x}");
    }
    let notes = |fs_type| -> TestResult<Vec<EmbeddingNote>> {
        let font = Font::from_bytes(with_fs_type(liberation_sans()?, fs_type)?, 0)?;
        Ok(font.embedding_notes().to_vec())
    };
    assert_eq!(notes(0x0000)?, []);
    assert_eq!(notes(0x0004)?, [EmbeddingNote::PreviewAndPrint]);
    assert_eq!(notes(0x0008)?, [EmbeddingNote::Editable]);
    assert_eq!(
        notes(0x0104)?,
        [EmbeddingNote::PreviewAndPrint, EmbeddingNote::WholeFont]
    );
    assert_eq!(
        EmbeddingNote::WholeFont.to_string(),
        "its license forbids subsetting, so the whole font is embedded"
    );
    Ok(())
}

#[test]
fn embeds_every_glyph_of_a_font_that_must_not_be_subset() -> TestResult {
    let whole = Font::from_bytes(with_fs_type(liberation_sans()?, 0x0100)?, 0)?;
    let subset = Font::from_bytes(liberation_sans()?, 0)?;
    let whole_pdf = one_line(&whole, "Ж")?.to_bytes()?;
    let subset_pdf = one_line(&subset, "Ж")?.to_bytes()?;
    let text = String::from_utf8_lossy(&whole_pdf);
    // A whole font keeps its name, and its glyph IDs are the font's own.
    assert!(
        text.contains("/BaseFont /LiberationSans "),
        "no untagged name"
    );
    assert!(!text.contains("+LiberationSans"));
    let face = FontFace::from_bytes(liberation_sans()?, 0)?;
    let zhe = face.glyph_id('Ж').ok_or("no Ж")?;
    assert_eq!(shown_cids(&text), [vec![zhe.to_u16()]]);
    assert!(whole_pdf.len() > 20 * subset_pdf.len());
    Ok(())
}

#[test]
fn embeds_the_default_instance_of_a_variable_font() -> TestResult {
    let variable = variable_minimal()?;
    assert!(FontFace::from_bytes(variable.clone(), 0)?.is_variable());
    // Subset, and whole where the license forbids subsetting.
    for (fs_type, notes) in [
        (0x0000, &[EmbeddingNote::DefaultInstance][..]),
        (
            0x0100,
            &[EmbeddingNote::WholeFont, EmbeddingNote::DefaultInstance],
        ),
    ] {
        let font = Font::from_bytes(with_fs_type(variable.clone(), fs_type)?, 0)?;
        assert_eq!(font.embedding_notes(), notes);
        let pdf = one_line(&font, "AÁ A")?.to_bytes()?;
        let programs: Vec<Stream> = streams(&pdf)?
            .into_iter()
            .filter(|stream| stream.dictionary.contains("/Length1 "))
            .collect();
        assert_eq!(programs.len(), 1);
        for program in programs {
            let tables = tables_of(&program.data)?;
            for tag in [b"fvar", b"avar", b"gvar", b"HVAR", b"MVAR"] {
                let name = String::from_utf8_lossy(tag);
                assert!(!tables.contains_key(tag), "{fs_type:#06x}: {name}");
            }
        }
        // The file is the one the default instance, minimal.ttf, gives: its outlines and
        // metrics.
        let default = Font::from_bytes(with_fs_type(minimal()?, fs_type)?, 0)?;
        assert!(
            pdf == one_line(&default, "AÁ A")?.to_bytes()?,
            "{fs_type:#06x}"
        );
    }
    assert_eq!(
        EmbeddingNote::DefaultInstance.to_string(),
        "it is a variable font; only its default instance is embedded"
    );
    Ok(())
}

#[test]
fn refuses_a_variable_font_with_cff2_outlines() -> TestResult {
    // Noto Sans with its outlines under the tag `CFF2` and a weight axis: a variable font
    // with CFF2 outlines, whose instances cannot be embedded yet. The library refuses it
    // itself, not only because the subsetter cannot read CFF2.
    let mut tables = tables_of(&noto_sans()?)?;
    let outlines = tables.remove(b"CFF ").ok_or("no CFF table")?;
    tables.insert(*b"CFF2", outlines);
    tables.insert(*b"fvar", weight_axis());
    let err = Font::from_bytes(font_of(&tables)?, 0).unwrap_err();
    assert!(
        matches!(
            &err,
            Error::Font {
                source: officewright_font::Error::UnsupportedOutlines {
                    format: Some(officewright_font::OutlineFormat::Cff2),
                    ..
                },
                ..
            }
        ),
        "{err:?}"
    );
    let source = std::error::Error::source(&err).ok_or("no source")?;
    assert_eq!(
        source.to_string(),
        "font face 0: CFF2 outlines cannot be subset yet"
    );
    Ok(())
}

#[test]
fn cuts_font_names_to_what_readers_accept() -> TestResult {
    // ISO 32000-1, Annex C: a reader has to accept names of up to 127 bytes. Every name
    // of the font in the file takes that much here: the font's own name is cut after
    // 120 bytes in a TrueType subset, which adds a tag of seven, after 109 in a CFF
    // subset, whose Type 0 font adds "-Identity-H" too, and after 127 in a whole font
    // (116 with CFF outlines). The fsType 0x0100 forbids subsetting.
    let long = "Long".repeat(50);
    let cases = [
        (minimal()?, None, 120, [127, 127, 127]),
        (noto_sans()?, None, 109, [127, 116, 116]),
        (liberation_sans()?, Some(0x0100), 127, [127, 127, 127]),
        (noto_sans()?, Some(0x0100), 116, [127, 116, 116]),
    ];
    for (data, fs_type, kept, lengths) in cases {
        let mut data = with_postscript_name(data, &long)?;
        if let Some(fs_type) = fs_type {
            data = with_fs_type(data, fs_type)?;
        }
        let font = Font::from_bytes(data, 0)?;
        assert_eq!(font.name(), &long[..kept]);
        let pdf = pdf_text(&one_line(&font, "A A")?)?;
        // The Type 0 font's /BaseFont, the CIDFont's and the descriptor's /FontName.
        let names = font_names(&pdf);
        assert_eq!(
            names.iter().map(|name| name.len()).collect::<Vec<_>>(),
            lengths
        );
        for name in names {
            assert!(name.contains(&long[..kept]), "{name}");
        }
    }
    // A name at the limit is kept whole.
    let font = Font::from_bytes(with_postscript_name(minimal()?, &long[..120])?, 0)?;
    assert_eq!(font.name(), &long[..120]);
    // A null character, which no PDF name may hold (ISO 32000-1, 7.3.5), is left out.
    let font = Font::from_bytes(with_postscript_name(minimal()?, "Foo\0Bar")?, 0)?;
    assert_eq!(font.name(), "FooBar");
    let pdf = pdf_text(&one_line(&font, "A")?)?;
    for name in font_names(&pdf) {
        assert!(name.ends_with("+FooBar"), "{name}");
    }
    assert!(!pdf.contains("#00"));
    Ok(())
}

#[test]
fn reports_fonts_it_cannot_use() -> TestResult {
    let err = Font::from_bytes(&b"not a font"[..], 0).unwrap_err();
    assert!(matches!(err, Error::Font { path: None, .. }), "{err:?}");
    assert_eq!(err.to_string(), "cannot use the font data");
    let core = officewright_core::Error::from(err);
    assert!(
        matches!(&core, officewright_core::Error::Malformed(message)
            if message.starts_with("cannot use the font data: data is not a TrueType")),
        "{core}"
    );

    // A face the file does not have is the caller's mistake, not damage.
    let err = Font::from_bytes(liberation_sans()?, 3).unwrap_err();
    assert!(matches!(err, Error::Font { .. }), "{err:?}");
    let core = officewright_core::Error::from(err);
    assert!(
        matches!(core, officewright_core::Error::InvalidArgument(_)),
        "{core}"
    );

    let missing = repository().join("tests/fonts/no-such-font.ttf");
    let err = Font::from_file(&missing, 0).unwrap_err();
    assert!(matches!(err, Error::Read { .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        format!("cannot read {}", missing.display())
    );

    let not_a_font = repository().join("tests/fonts/liberation/LICENSE");
    let err = Font::from_file(&not_a_font, 0).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("cannot use the font in {}", not_a_font.display())
    );
    Ok(())
}

#[test]
fn equal_documents_give_equal_files() -> TestResult {
    let make = || -> TestResult<Vec<u8>> {
        let font = Font::from_bytes(noto_sans()?, 0)?;
        let text = "Съешь же ещё этих мягких булок";
        Ok(text_to_pdf(text, PageSize::A4, &font, Pt(11.0))?.to_bytes()?)
    };
    assert_eq!(make()?, make()?);
    Ok(())
}

#[test]
fn from_file_reads_the_same_font_as_from_bytes() -> TestResult {
    let path = repository().join("tests/fonts/liberation/LiberationSans-Regular.ttf");
    let from_file = Font::from_file(&path, 0)?;
    assert_eq!(from_file, Font::from_bytes(liberation_sans()?, 0)?);
    let face = FontFace::from_bytes(liberation_sans()?, 0)?;
    assert_eq!(from_file, Font::from_face(face)?);
    Ok(())
}

/// A book of the fonts in tests/fonts, without the system fonts, so the results are the
/// same on every machine.
fn test_fonts() -> TestResult<FontBook> {
    let mut book = FontBook::new();
    book.add_dir(repository().join("tests/fonts"))?;
    Ok(book)
}

#[test]
fn draws_the_styles_a_resolved_face_lacks() -> TestResult {
    let book = test_fonts()?;
    let mut resolver = FontResolver::new(&book);
    let request =
        |bold: bool, italic: bool| FontRequest::new("Noto Sans").bold(bold).italic(italic);
    // Noto Sans has only a regular face in tests/fonts: every style is drawn on top of it.
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    for (y, (bold, italic)) in [
        (700.0, (false, false)),
        (680.0, (true, true)),
        (660.0, (false, true)),
        (640.0, (true, false)),
    ] {
        let font = Font::resolve(&mut resolver, &request(bold, italic))?;
        page.add_text(Pt(72.0), Pt(y), &font, Pt(12.0), "Noto")?;
    }
    // Liberation Sans has an italic face, which is drawn as it is.
    let liberation = Font::resolve(
        &mut resolver,
        &FontRequest::new("Liberation Sans").italic(true),
    )?;
    page.add_text(Pt(72.0), Pt(620.0), &liberation, Pt(12.0), "Sans")?;
    // The stroke grows with the size: 0.8 pt at 24 pt.
    let bold = Font::resolve(&mut resolver, &request(true, false))?;
    page.add_text(Pt(72.0), Pt(590.0), &bold, Pt(24.0), "Noto")?;
    let pdf = pdf_text(&doc)?;
    // A stroke a thirtieth of 12 pt wide, filled and stroked; a slant of a third about the
    // baseline, inside `q` … `Q`.
    for part in [
        "BT\n/F1 12 Tf\n72 700 Td\n",
        "q\n0.4 w\nBT\n/F1 12 Tf\n2 Tr\n1 0 0.3333 1 72 680 Tm\n",
        "q\nBT\n/F1 12 Tf\n1 0 0.3333 1 72 660 Tm\n",
        "q\n0.4 w\nBT\n/F1 12 Tf\n2 Tr\n72 640 Td\n",
        "BT\n/F2 12 Tf\n72 620 Td\n",
        "q\n0.8 w\nBT\n/F1 24 Tf\n2 Tr\n72 590 Td\n",
    ] {
        assert!(pdf.contains(part), "no {part:?} in {pdf}");
    }
    assert_eq!(pdf.matches("Tj\nET\nQ\n").count(), 4, "{pdf}");
    // The five lines in Noto Sans share one font resource, and the file embeds it once.
    assert_eq!(pdf.matches("/Subtype /Type0").count(), 2, "{pdf}");
    Ok(())
}

#[test]
fn resolves_families_and_reports_the_substitutions() -> TestResult {
    let book = test_fonts()?;
    let mut resolver = FontResolver::new(&book);
    let liberation = Font::resolve(&mut resolver, &FontRequest::new("Liberation Sans"))?;
    assert_eq!(liberation.name(), "LiberationSans");
    // Windows compares family names without regard to case, and so does Word.
    let noto = Font::resolve(&mut resolver, &FontRequest::new("noto sans"))?;
    assert_eq!(noto.name(), "NotoSans-Regular");
    assert!(resolver.substitutions().is_empty());

    // Arial's metric-compatible substitute is the same font as Liberation Sans.
    assert_eq!(
        Font::resolve(&mut resolver, &FontRequest::new("Arial"))?,
        liberation
    );
    // The bold face of tests/fonts is used as it is.
    let bold = Font::resolve(
        &mut resolver,
        &FontRequest::new("Liberation Sans").bold(true),
    )?;
    assert_eq!(bold.name(), "LiberationSans-Bold");
    // Noto Sans has no bold face there, so its regular face is drawn bold, and the
    // report says so.
    let noto_bold = Font::resolve(&mut resolver, &FontRequest::new("Noto Sans").bold(true))?;
    assert_eq!(noto_bold, noto);
    let calibri = Font::resolve(&mut resolver, &FontRequest::new("Calibri"))?;
    assert_eq!(calibri.name(), "Carlito-Regular");
    // Verdana has no metric-compatible substitute, so a common sans-serif font stands
    // in, and the report says so.
    let verdana = Font::resolve(&mut resolver, &FontRequest::new("Verdana"))?;
    assert_eq!(verdana, liberation);
    let report: Vec<String> = resolver
        .substitutions()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        report,
        [
            "\"Arial\" → \"Liberation Sans\" (metric-compatible substitute)",
            "\"Noto Sans\" bold → \"Noto Sans\" with synthetic bold",
            "\"Calibri\" → \"Carlito\" (metric-compatible substitute)",
            "\"Verdana\" → \"Liberation Sans\" (fallback; not installed)",
        ]
    );
    let fallback = resolver.substitutions().get(3).ok_or("no Verdana")?;
    assert_eq!(fallback.kind(), ResolutionKind::Fallback);
    assert_eq!(fallback.uninstalled_substitute(), None);
    Ok(())
}

#[test]
fn text_in_one_font_that_asks_for_georgia_gets_a_font_with_all_its_letters() -> TestResult {
    // Gelasio, which the layout engine takes for Georgia, has no Cyrillic letters, few Greek
    // ones and no bullet, and a Font draws nothing in another font.
    let book = test_fonts()?;
    for (bold, name, report) in [
        (
            false,
            "LiberationSerif",
            "\"Georgia\" → \"Liberation Serif\" (fallback; not installed)",
        ),
        (
            true,
            "LiberationSerif-Bold",
            "\"Georgia\" bold → \"Liberation Serif\" (fallback; not installed)",
        ),
    ] {
        let mut resolver = FontResolver::new(&book);
        let georgia = Font::resolve(&mut resolver, &FontRequest::new("Georgia").bold(bold))?;
        assert_eq!(georgia.name(), name);
        for text in ["Contract", "Договір № 25", "Συμφωνία", "●"] {
            assert!(georgia.text_width(text, Pt(12.0))?.0 > 0.0, "{text}");
        }
        let [substitution] = resolver.substitutions() else {
            return Err(format!("{:?}", resolver.substitutions()).into());
        };
        assert_eq!(substitution.to_string(), report);
        assert_eq!(substitution.line_height(), None);
        assert_eq!(substitution.uninstalled_substitute(), None);
    }
    Ok(())
}

#[test]
fn reports_a_family_nothing_stands_in_for() -> TestResult {
    let book = FontBook::new();
    let mut resolver = FontResolver::new(&book);
    let err = Font::resolve(&mut resolver, &FontRequest::new("Calibri")).unwrap_err();
    assert!(matches!(err, Error::FontNotFound { .. }), "{err:?}");
    assert_eq!(err.to_string(), "no font found for family \"Calibri\"");
    assert!(matches!(
        officewright_core::Error::from(err),
        officewright_core::Error::Unsupported(_)
    ));
    let report = resolver.substitutions().first().ok_or("no report")?;
    assert_eq!(report.to_string(), "\"Calibri\" → no font available");
    Ok(())
}

#[test]
fn reports_a_chosen_font_file_that_went_away() -> TestResult {
    let dir = std::env::temp_dir().join(format!("officewright-pdf-gone-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("minimal.ttf");
    std::fs::write(&path, minimal()?)?;
    let mut book = FontBook::new();
    book.add_dir(&dir)?;
    std::fs::remove_file(&path)?;
    let mut resolver = FontResolver::new(&book);
    let err = Font::resolve(&mut resolver, &FontRequest::new("Officewright Test")).unwrap_err();
    std::fs::remove_dir_all(&dir)?;
    assert!(matches!(err, Error::Font { path: Some(_), .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        format!("cannot use the font in {}", path.display())
    );
    Ok(())
}

#[test]
fn the_fonts_of_a_document_share_its_subset_budget() -> TestResult {
    // What reducing Noto Sans (CFF) to the glyphs of "Hello" reads.
    let noto = noto_sans()?;
    let face = FontFace::from_bytes(noto.clone(), 0)?;
    let glyphs = "Hello"
        .chars()
        .map(|ch| face.glyph_id(ch).ok_or("no glyph"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut budget = SubsetBudget::new(u64::MAX);
    face.subset_within(glyphs, &mut budget)?;
    let one = u64::MAX - budget.left();
    assert!(one > 0);

    // A second font: the same file with a byte after its tables, which is no longer
    // the same font to the document.
    let mut copy = noto.clone();
    copy.push(0);
    let fonts = [Font::from_bytes(noto, 0)?, Font::from_bytes(copy, 0)?];
    let liberation = Font::from_bytes(liberation_sans()?, 0)?;
    let document = |units: u64| -> TestResult<Document> {
        let mut doc = Document::new();
        assert_eq!(doc.subset_budget(), 1 << 25);
        doc.set_subset_budget(units);
        let page = doc.add_page(PageSize::A4)?;
        page.add_text(Pt(72.0), Pt(700.0), &fonts[0], Pt(12.0), "Hello")?;
        page.add_text(Pt(72.0), Pt(680.0), &liberation, Pt(12.0), "Hello")?;
        page.add_text(Pt(72.0), Pt(660.0), &fonts[1], Pt(12.0), "Hello")?;
        Ok(doc)
    };

    // Both CFF fonts within the budget; TrueType takes nothing. Each writing of the
    // document has the whole budget.
    let doc = document(2 * one)?;
    let pdf = doc.to_bytes()?;
    assert_eq!(doc.to_bytes()?, pdf);
    let err = document(2 * one - 1)?.to_bytes().unwrap_err();
    let Error::Embed { font, source } = &err else {
        return Err(format!("{err:?}").into());
    };
    assert_eq!(font, "NotoSans-Regular");
    assert!(
        matches!(source, officewright_font::Error::TableOverLimit { .. }),
        "{source:?}"
    );
    assert_eq!(
        std::error::Error::source(source)
            .ok_or("no cause")?
            .to_string(),
        format!(
            "decompiling the glyphs to keep, up to glyph {}, reads more than the {} operands, \
             operators and hint mask bytes left of its budget",
            face.glyph_id('o').ok_or("no glyph")?.to_u16(),
            one - 1
        )
    );
    assert!(matches!(
        officewright_core::Error::from(err),
        officewright_core::Error::LimitExceeded(_)
    ));
    // One font fits in a budget of what it reads.
    let mut doc = Document::new();
    doc.set_subset_budget(one);
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &fonts[0], Pt(12.0), "Hello")?;
    doc.to_bytes()?;
    Ok(())
}

#[test]
fn a_font_kept_whole_takes_from_the_subset_budget() -> TestResult {
    // Noto Sans (CFF) whose license forbids subsetting: the document embeds all its
    // glyphs, and reducing it reads what all of them read.
    let noto = with_fs_type(noto_sans()?, 0x0100)?;
    let face = FontFace::from_bytes(noto.clone(), 0)?;
    let mut budget = SubsetBudget::new(u64::MAX);
    face.subset_within(
        (0..face.glyph_count()).map(officewright_font::GlyphId::new),
        &mut budget,
    )?;
    let whole = u64::MAX - budget.left();
    let font = Font::from_bytes(noto, 0)?;
    assert!(font.embedding_notes().contains(&EmbeddingNote::WholeFont));
    let mut doc = Document::new();
    doc.add_page(PageSize::A4)?
        .add_text(Pt(72.0), Pt(700.0), &font, Pt(12.0), "Hello")?;
    doc.set_subset_budget(whole - 1);
    let err = doc.to_bytes().unwrap_err();
    assert!(
        matches!(
            &err,
            Error::Embed {
                source: officewright_font::Error::TableOverLimit { .. },
                ..
            }
        ),
        "{err:?}"
    );
    doc.set_subset_budget(whole);
    doc.to_bytes()?;
    Ok(())
}

/// An INDEX of the CFF format with `items`.
fn cff_index(items: &[Vec<u8>]) -> TestResult<Vec<u8>> {
    if items.is_empty() {
        return Ok(vec![0, 0]);
    }
    let mut offsets = vec![1];
    for item in items {
        offsets.push(offsets.last().ok_or("no offset")? + item.len());
    }
    let mut out = u16::try_from(items.len())?.to_be_bytes().to_vec();
    out.push(4);
    for offset in offsets {
        out.extend(u32::try_from(offset)?.to_be_bytes());
    }
    for item in items {
        out.extend(item);
    }
    Ok(out)
}

/// A SID-keyed `CFF ` table of `glyphs` glyphs: `.notdef` calls global subroutine 1 `calls`
/// times, which calls global subroutine 0, a bare return, 2,000 times; the other glyphs
/// are empty. Decompiling `.notdef` reads `calls` × 6,003 + 1 operands and operators.
fn cff_with_heavy_notdef(glyphs: usize, calls: usize) -> TestResult<Vec<u8>> {
    // Five-byte integers keep the Top DICT's size whatever the offsets.
    let int = |value: usize| -> TestResult<Vec<u8>> {
        Ok([vec![29], i32::try_from(value)?.to_be_bytes().to_vec()].concat())
    };
    // Two global subroutines have a bias of 107: operand 32 (-107) calls 0, 33 calls 1.
    let mut subr = [32, 29].repeat(2000);
    subr.push(11);
    let global = cff_index(&[vec![11], subr])?;
    let mut notdef = [33, 29].repeat(calls);
    notdef.push(14);
    let mut charstrings = vec![notdef];
    charstrings.resize(glyphs, vec![14]);
    let charstrings = cff_index(&charstrings)?;
    let private = vec![139, 20];
    let head = [1, 0, 4, 1];
    let names = cff_index(&[b"Heavy".to_vec()])?;
    let top = |charstrings_at, private_at| -> TestResult<Vec<u8>> {
        Ok([
            int(charstrings_at)?,
            vec![17],
            int(private.len())?,
            int(private_at)?,
            vec![18],
        ]
        .concat())
    };
    let top_len = cff_index(&[top(0, 0)?])?.len();
    let strings = cff_index(&[])?;
    let charstrings_at = head.len() + names.len() + top_len + strings.len() + global.len();
    let private_at = charstrings_at + charstrings.len();
    let top = top(charstrings_at, private_at)?;
    Ok([
        head.to_vec(),
        names,
        cff_index(&[top])?,
        strings,
        global,
        charstrings,
        private,
    ]
    .concat())
}

#[test]
fn opening_a_font_bounds_what_its_notdef_reads() -> TestResult {
    // Noto Sans with a `CFF ` table whose `.notdef` reads 60,031 or 66,034 operands and
    // operators: opening the font reduces it to `.notdef` within 65,536, far more than a
    // real glyph reads, so that a document of many crafted fonts opens quickly.
    let noto = noto_sans()?;
    let glyphs = FontFace::from_bytes(noto.clone(), 0)?.glyph_count();
    let font = |calls| -> TestResult<Vec<u8>> {
        let mut tables = tables_of(&noto)?;
        tables.insert(*b"CFF ", cff_with_heavy_notdef(usize::from(glyphs), calls)?);
        font_of(&tables)
    };
    let opened = Font::from_bytes(font(10)?, 0)?;
    one_line(&opened, "Hello")?.to_bytes()?;
    let err = Font::from_bytes(font(11)?, 0).unwrap_err();
    let Error::Font { source, .. } = &err else {
        return Err(format!("{err:?}").into());
    };
    assert!(
        matches!(source, officewright_font::Error::TableOverLimit { .. }),
        "{source:?}"
    );
    assert_eq!(
        std::error::Error::source(source)
            .ok_or("no cause")?
            .to_string(),
        "decompiling the glyphs to keep, up to glyph 0, reads more than the 65536 operands, \
         operators and hint mask bytes left of its budget"
    );
    assert!(matches!(
        officewright_core::Error::from(err),
        officewright_core::Error::LimitExceeded(_)
    ));
    Ok(())
}
