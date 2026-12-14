//! A font embedded as Word embeds it again when it saves a document (#669): Word 16 re-saved
//! `word-rules/E-embedded-font.docx`, which embeds Liberation Mono, with the font's family,
//! unique and full names (name IDs 1, 3 and 4) renamed to `___WRD_EMBED_SUB_1349`, `head`'s
//! checksum adjustment recomputed and a new `w:fontKey`. The test builds such a font from
//! `tests/fonts` while it runs, so that no modified font is committed. It reads
//! `tests/fonts` at the root of the repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Document, RenderOptions};
use officewright_font::FontFace;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// The key Word wrote for the font in its re-saved copy.
const KEY: &str = "{7BF4C1C6-9562-4648-861B-7356D9A08B14}";

/// The name Word gave the font in its re-saved copy.
const RENAMED: &str = "___WRD_EMBED_SUB_1349";

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The checksum of a table (OpenType, "Calculating checksums"): its 32-bit words summed,
/// the last padded with zeros.
fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0_u32, |sum, chunk| {
        let mut word = [0; 4];
        word.iter_mut()
            .zip(chunk)
            .for_each(|(to, from)| *to = *from);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// `name` with records 1, 3 and 4 of the Macintosh and Windows platforms renamed as Word
/// renames them, the other records as they are, and how many it renamed.
fn renamed_names(name: &[u8]) -> Option<(Vec<u8>, usize)> {
    let count = usize::from(read_u16(name, 2)?);
    let storage = usize::from(read_u16(name, 4)?);
    let mut records = Vec::new();
    let mut strings: Vec<u8> = Vec::new();
    let mut renamed = 0;
    for record in 0..count {
        let at = 6 + record * 12;
        let platform = read_u16(name, at)?;
        let id = read_u16(name, at + 6)?;
        let length = usize::from(read_u16(name, at + 8)?);
        let offset = storage + usize::from(read_u16(name, at + 10)?);
        let text = match id {
            1 | 4 => Some(RENAMED.to_owned()),
            3 => Some(format!("{RENAMED}:Subset")),
            _ => None,
        };
        let bytes: Vec<u8> = match (text, platform) {
            (Some(text), 1) => text.into_bytes(),
            (Some(text), 3) => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => name.get(offset..offset + length)?.to_vec(),
        };
        if matches!(id, 1 | 3 | 4) && matches!(platform, 1 | 3) {
            renamed += 1;
        }
        records.extend_from_slice(name.get(at..at + 8)?);
        records.extend_from_slice(&u16::try_from(bytes.len()).ok()?.to_be_bytes());
        records.extend_from_slice(&u16::try_from(strings.len()).ok()?.to_be_bytes());
        strings.extend_from_slice(&bytes);
    }
    let mut out = name.get(0..4)?.to_vec();
    out.extend_from_slice(&u16::try_from(6 + records.len()).ok()?.to_be_bytes());
    out.extend_from_slice(&records);
    out.extend_from_slice(&strings);
    Some((out, renamed))
}

/// The font with its `name` table renamed, laid out again, every table checksum and
/// `head`'s checksum adjustment recomputed, and how many names it renamed.
fn as_word_embeds(font: &[u8]) -> Option<(Vec<u8>, usize)> {
    let count = usize::from(read_u16(font, 4)?);
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut renamed = 0;
    for n in 0..count {
        let at = 12 + n * 16;
        let tag: [u8; 4] = font.get(at..at + 4)?.try_into().ok()?;
        let offset = read_u32(font, at + 8)? as usize;
        let length = read_u32(font, at + 12)? as usize;
        let mut data = font.get(offset..offset + length)?.to_vec();
        if &tag == b"name" {
            (data, renamed) = renamed_names(&data)?;
        }
        if &tag == b"head" {
            data.get_mut(8..12)?.fill(0);
        }
        tables.push((tag, data));
    }
    let mut out = font.get(..12)?.to_vec();
    let mut offset = 12 + count * 16;
    let mut body = Vec::new();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(data).to_be_bytes());
        out.extend_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
        out.extend_from_slice(&u32::try_from(data.len()).ok()?.to_be_bytes());
        body.extend_from_slice(data);
        let padded = data.len().next_multiple_of(4);
        body.resize(body.len() + padded - data.len(), 0);
        offset += padded;
    }
    out.extend_from_slice(&body);
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out));
    let head = tables.iter().position(|(tag, _)| tag == b"head")?;
    let at = read_u32(&out, 12 + head * 16 + 8)? as usize;
    out.get_mut(at + 8..at + 12)?
        .copy_from_slice(&adjustment.to_be_bytes());
    Some((out, renamed))
}

/// The font obfuscated with `key` (ECMA-376 Part 1, §17.8.1): its first 32 bytes XORed with
/// the key's bytes, read from its hexadecimal digits in reverse order.
fn obfuscated(font: &[u8], key: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = key
        .chars()
        .filter_map(|digit| digit.to_digit(16))
        .map(|digit| digit as u8)
        .collect();
    let mut bytes: Vec<u8> = digits
        .chunks(2)
        .map(|pair| pair.iter().fold(0, |byte, digit| byte * 16 + digit))
        .collect();
    if bytes.len() != 16 {
        return None;
    }
    bytes.reverse();
    let mut out = font.to_vec();
    for (byte, mask) in out.iter_mut().take(32).zip(bytes.iter().cycle()) {
        *byte ^= mask;
    }
    Some(out)
}

/// A document with "Mono" in Liberation Mono, which it embeds as `program`.
fn embedding(program: Vec<u8>) -> Vec<u8> {
    let rels = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let document = format!(
        r#"<w:document xmlns:w="{W}"><w:body><w:p><w:r><w:rPr><w:rFonts w:ascii="Liberation Mono" w:hAnsi="Liberation Mono"/></w:rPr><w:t>Mono</w:t></w:r></w:p></w:body></w:document>"#
    );
    let fonts = format!(
        r#"<w:fonts xmlns:w="{W}" xmlns:r="{rels}"><w:font w:name="Liberation Mono"><w:embedRegular r:id="rId1" w:fontKey="{KEY}"/></w:font></w:fonts>"#
    );
    let settings = format!(r#"<w:settings xmlns:w="{W}"><w:embedTrueTypeFonts/></w:settings>"#);
    let entries: Vec<(&str, Vec<u8>)> = vec![
        (
            "[Content_Types].xml",
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="odttf" ContentType="application/vnd.openxmlformats-officedocument.obfuscatedFont"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/fontTable.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml"/><Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/></Types>"#.to_vec(),
        ),
        (
            "_rels/.rels",
            format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rels}/officeDocument" Target="word/document.xml"/></Relationships>"#).into_bytes(),
        ),
        ("word/document.xml", document.into_bytes()),
        (
            "word/_rels/document.xml.rels",
            format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rels}/fontTable" Target="fontTable.xml"/><Relationship Id="rId2" Type="{rels}/settings" Target="settings.xml"/></Relationships>"#).into_bytes(),
        ),
        ("word/fontTable.xml", fonts.into_bytes()),
        (
            "word/_rels/fontTable.xml.rels",
            format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rels}/font" Target="fonts/font1.odttf"/></Relationships>"#).into_bytes(),
        ),
        ("word/fonts/font1.odttf", program),
        ("word/settings.xml", settings.into_bytes()),
    ];
    zip(&entries)
}

#[test]
fn draws_text_in_a_font_embedded_as_word_embeds_it_again() {
    let original = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fonts/liberation/LiberationMono-Regular.ttf"),
    )
    .unwrap();
    let (program, renamed) = as_word_embeds(&original).unwrap();
    assert_eq!(renamed, 6, "three names on two platforms");
    // The font as Word wrote it: renamed, its PostScript name kept, and whole.
    let face = FontFace::from_bytes(program.clone(), 0).unwrap();
    assert_eq!(face.names().family(), Some(RENAMED));
    assert_eq!(face.names().full_name(), Some(RENAMED));
    assert_eq!(face.names().postscript_name(), Some("LiberationMono"));
    assert_eq!(checksum(&program), 0xB1B0_AFBA);

    let document = Document::from_bytes(embedding(obfuscated(&program, KEY).unwrap())).unwrap();
    // The document's font reads the program back, de-obfuscated with the new key.
    let embedded = document.fonts()[0].embedded()[0].program().unwrap();
    assert_eq!(embedded, program.as_slice());
    let (pdf, report) = document
        .save_pdf_bytes(&RenderOptions::new().with_system_fonts(false))
        .unwrap();
    // The text, which names the font table's font, reaches the renamed program: it is
    // embedded as a subset under the PostScript name Word keeps, and the report says
    // nothing of the font.
    assert!(
        pdf.windows(b"+LiberationMono".len())
            .any(|window| window == b"+LiberationMono")
    );
    let listed: Vec<String> = report.iter().map(ToString::to_string).collect();
    assert!(
        listed
            .iter()
            .all(|entry| !entry.contains("Liberation Mono") && !entry.contains(RENAMED)),
        "{listed:?}"
    );
}

/// A ZIP archive with the entries stored.
fn zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name = name.as_bytes();
        let offset = out.len() as u32;
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        for header in [&mut out, &mut central] {
            header.extend_from_slice(&crc.to_le_bytes());
            header.extend_from_slice(&(data.len() as u32).to_le_bytes());
            header.extend_from_slice(&(data.len() as u32).to_le_bytes());
            header.extend_from_slice(&(name.len() as u16).to_le_bytes());
            header.extend_from_slice(&[0, 0]);
        }
        central.extend_from_slice(&[0; 10]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
        out.extend_from_slice(name);
        out.extend_from_slice(data);
    }
    let directory = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&directory.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
