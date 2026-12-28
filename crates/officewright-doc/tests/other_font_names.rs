//! `generated/contract-zh.docx` with another name for SimSun in its font table breaks its pages
//! where Word's reference does. It reads `tests/corpus` and `tests/fonts` at the root of the
//! repository, so it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::collections::HashSet;
use std::path::Path;

use officewright_doc::{Compression, Document, RenderOptions};

/// SimSun as a font of simplified Chinese whose other name is Microsoft YaHei.
const FONT_TABLE: &str = r#"<w:fonts xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:font w:name="SimSun"><w:altName w:val="Microsoft YaHei"/><w:charset w:val="86"/></w:font></w:fonts>"#;

/// The checksum a ZIP file holds of `data`.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc: u32, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    })
}

/// `package`, whose parts are stored uncompressed, with [`FONT_TABLE`], padded to the length
/// of its own font table, in place of that; `None` where it has no such part.
fn with_font_table(package: &[u8]) -> Option<Vec<u8>> {
    let name = b"word/fontTable.xml";
    let places = package.windows(name.len()).enumerate();
    let places = places.filter_map(|(at, bytes)| (bytes == name).then_some(at));
    let mut changed = package.to_vec();
    let mut replaced = false;
    for at in places {
        // The name ends the part's header, before its data, and its entry in the directory;
        // both hold the checksum and then the length.
        let starts = |back: usize, signature: &[u8]| {
            let bytes = at.checked_sub(back).and_then(|start| package.get(start..));
            bytes.is_some_and(|bytes| bytes.starts_with(signature))
        };
        let header = starts(30, b"PK\x03\x04");
        let checksum = match header {
            true => at - 16,
            false if starts(46, b"PK\x01\x02") => at - 30,
            false => continue,
        };
        let size = package.get(checksum + 4..checksum + 8)?.try_into().ok()?;
        let size = usize::try_from(u32::from_le_bytes(size)).ok()?;
        let table = format!("{FONT_TABLE:size$}").into_bytes();
        if table.len() != size {
            return None;
        }
        let sum = crc32(&table).to_le_bytes();
        changed.splice(checksum..checksum + 4, sum);
        if header {
            let data = at + name.len();
            changed.splice(data..data + size, table);
            replaced = true;
        }
    }
    replaced.then_some(changed)
}

/// On how many baselines the text of each page of `pdf` stands.
fn baselines(pdf: &[u8]) -> Vec<usize> {
    let pdf = String::from_utf8_lossy(pdf);
    pdf.split("endstream")
        .map(|stream| {
            let texts = stream.lines().filter_map(|line| line.strip_suffix(" Tm"));
            let heights: HashSet<_> = texts.filter_map(|text| text.rsplit(' ').next()).collect();
            heights.len()
        })
        .filter(|&count| count > 0)
        .collect()
}

#[test]
fn text_in_a_font_word_has_is_not_on_the_lines_of_its_other_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package = std::fs::read(root.join("tests/corpus/generated/contract-zh.docx")).unwrap();
    let document = Document::from_bytes(with_font_table(&package).unwrap()).unwrap();
    let options = RenderOptions::new()
        .with_system_fonts(false)
        .with_font_dir(root.join("tests/fonts"))
        .with_compression(Compression::None);
    let (pdf, _) = document.save_pdf_bytes(&options).unwrap();
    // As in the reference's geometry.json, the footers and, on the second page, two columns
    // of signatures included.
    assert_eq!(baselines(&pdf), [28, 6]);
}
