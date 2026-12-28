//! The font table part (`w:fonts`, ECMA-376 Part 1, §17.8): each `w:font` is read, and
//! every element is kept for writing. Attributes are kept as written; typed values are
//! checked, and a child written twice is ignored after the first, with a diagnostic, as
//! in `w:sectPr`. An `mc:AlternateContent` directly under `w:fonts` is kept whole, and
//! the fonts in the branch it takes are read.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use officewright_opc::mce::Processor;
use officewright_opc::xml::{Event, Input};
use officewright_opc::{Part, PartName};

use super::capture::{Budget, Capture, Notes};
use super::properties::{Report, long_hex, on_off, on_off_attribute, value};
use super::{R, R_STRICT, W, W_STRICT, shorten};
use crate::diagnostic::{DiagnosticKind, Diagnostics};
use crate::model::fonts::{
    EmbeddedFontReference, EmbeddedFontStyle, FontDeclaration, FontFamily, FontPitch,
    FontSignature, Program,
};
use crate::model::xml::Element;
use crate::model::{Document, Names};
use crate::{Error, Limits, Result};

pub(super) fn read(
    document: &mut Document,
    xml: &[u8],
    part: &str,
    limits: &Limits,
    diagnostics: &mut Diagnostics,
    budget: &mut Budget,
) -> Result<()> {
    let opc = |err: officewright_opc::Error| Error::from(err.in_part(part));
    let input = Input::decode(xml).map_err(opc)?;
    let mut reader = input.reader(limits.package());
    let mut mce = Processor::new(&mut reader);
    let w = [reader.intern(W), reader.intern(W_STRICT)];
    for namespace in w.iter().chain(&[reader.intern(R), reader.intern(R_STRICT)]) {
        mce.understand(*namespace);
    }
    let names = document.names;
    let mut fonts: Vec<FontDeclaration> = Vec::new();
    let mut c = Capture::new(document, part, input.as_str(), diagnostics, budget);
    let mut in_root = false;
    while let Some(event) = reader.read_event().map_err(opc)? {
        match event {
            Event::Start(tag) => {
                c.at = tag.offset();
                let disposition = mce.start(&reader, &tag).map_err(opc)?;
                if !in_root {
                    if !w.iter().any(|&namespace| tag.name().is(namespace, "fonts")) {
                        let message = format!(
                            "the root element is <{}>, not w:fonts",
                            shorten(tag.name().qname().as_str())
                        );
                        return Err(opc(reader.error(tag.offset(), message)));
                    }
                    in_root = true;
                    continue;
                }
                let offset = tag.offset();
                // Every element is kept with the document's tokens for writing. An
                // mc:AlternateContent is kept whole, and the children of the branch it
                // takes are read in its place; so are the children of an ignorable element
                // whose content mc:ProcessContent names.
                let span = c.capture(&mut reader, &mut mce, tag, Some(disposition))?;
                for span in c.through_alternates(span) {
                    if c.document.element(span).local_in(&names.w) != Some("font") {
                        continue;
                    }
                    let mut read = None;
                    let mut notes = c.notes();
                    c.check(span, offset, |element, report| {
                        read = font(element, &names, report, &mut notes);
                    });
                    c.diagnose_notes(offset, notes);
                    let Some(font) = read else {
                        c.diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                            "a w:font without a w:name is ignored".into()
                        });
                        continue;
                    };
                    fonts.push(font);
                }
            }
            Event::End(_) => mce.end(),
            _ => {}
        }
    }
    // An index of the names in lower case, built once: the first declaration of a name
    // counts.
    let mut index = std::collections::HashMap::new();
    for (n, font) in fonts.iter().enumerate() {
        if let Ok(n) = u32::try_from(n) {
            index
                .entry(crate::model::fold_case(font.name()))
                .or_insert(n);
        }
    }
    c.document.fonts = fonts;
    c.document.font_index = index;
    Ok(())
}

/// The children of a `w:font`, each of which the schema allows once.
const ONCE: [&str; 11] = [
    "altName",
    "panose1",
    "charset",
    "family",
    "notTrueType",
    "pitch",
    "sig",
    "embedRegular",
    "embedBold",
    "embedItalic",
    "embedBoldItalic",
];

/// A `w:font`; `None` without a `w:name`.
fn font(
    element: Element<'_>,
    names: &Names,
    report: Report<'_>,
    notes: &mut Notes,
) -> Option<FontDeclaration> {
    let w = &names.w;
    let mut font = FontDeclaration {
        name: element.attribute(w, "name")?.into(),
        alternative_name: None,
        panose: None,
        charset: None,
        character_set: None,
        family: None,
        pitch: None,
        signature: None,
        not_true_type: None,
        embedded: Vec::new(),
    };
    let mut seen: Vec<&str> = Vec::new();
    for child in element.children_through_alternates(names.mc) {
        let Some(local) = child.local_in(w) else {
            continue;
        };
        // CT_Font writes each of its children once.
        if ONCE.contains(&local) {
            if seen.contains(&local) {
                notes.add(|| format!("a second w:{local} in a w:font is ignored"));
                continue;
            }
            seen.push(local);
        }
        match local {
            "altName" => font.alternative_name = child.attribute(w, "val").map(Into::into),
            "panose1" => font.panose = value(child, names, "val", panose, report),
            "charset" => {
                // ST_UcharHexNumber: one byte, two hexadecimal digits.
                font.charset = value(
                    child,
                    names,
                    "val",
                    |v| {
                        (v.len() == 2 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                            .then(|| u8::from_str_radix(v, 16).ok())
                            .flatten()
                    },
                    report,
                );
                font.character_set = child.attribute(w, "characterSet").map(Into::into);
            }
            "family" => font.family = value(child, names, "val", FontFamily::from_xml, report),
            "pitch" => font.pitch = value(child, names, "val", FontPitch::from_xml, report),
            "sig" => {
                // CT_FontSig requires all six; without one, or with one not valid, the
                // signature is not read, since zeros would say the font covers nothing.
                const BITS: [&str; 6] = ["usb0", "usb1", "usb2", "usb3", "csb0", "csb1"];
                if BITS.iter().any(|bits| child.attribute(w, bits).is_none()) {
                    notes.add(|| "a w:sig without all six of its attributes is ignored".into());
                }
                let mut read = [None; 6];
                for (slot, bits) in read.iter_mut().zip(BITS) {
                    *slot = value(child, names, bits, long_hex, report);
                }
                if let [Some(u0), Some(u1), Some(u2), Some(u3), Some(c0), Some(c1)] = read {
                    font.signature = Some(FontSignature {
                        unicode: [u0, u1, u2, u3],
                        code_pages: [c0, c1],
                    });
                }
            }
            "notTrueType" => font.not_true_type = on_off(child, names, report),
            "embedRegular" | "embedBold" | "embedItalic" | "embedBoldItalic" => {
                let (Some(style), Some(id)) = (
                    EmbeddedFontStyle::from_xml(local),
                    child.attribute(&names.r, "id"),
                ) else {
                    notes.add(|| format!("a w:{local} without r:id is ignored"));
                    continue;
                };
                font.embedded.push(EmbeddedFontReference {
                    style,
                    relationship_id: id.into(),
                    key: child.attribute(w, "fontKey").map(Into::into),
                    subsetted: on_off_attribute(child, names, "subsetted", report),
                    program: None,
                });
            }
            _ => {}
        }
    }
    Some(font)
}

/// ST_Panose: ten bytes, twenty hexadecimal digits.
fn panose(value: &str) -> Option<[u8; 10]> {
    if value.len() != 20 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 10];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(value.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(bytes)
}

/// The most different programs kept of one font part, each a copy of the whole part, since
/// [`EmbeddedFontReference::program`] gives a program as one slice. A font is obfuscated
/// with one key, so a document that is right needs one. The second is for a key that is
/// wrong and still gives the first four bytes of a font: written before the right one, it
/// does not take the font away. More would cost memory in proportion to the keys written,
/// not to what the package holds.
const MAX_PROGRAMS_OF_A_PART: usize = 2;

/// A font embedded in a part the package has, whose program is still to be read.
struct Request<'d> {
    /// The name of the font that embeds it.
    font: &'d str,
    embedded: &'d mut EmbeddedFontReference,
    /// The key of its `w:fontKey`, if it has one.
    key: Option<[u8; 16]>,
}

/// Which font a diagnostic of the font table `place` is about.
fn describe(place: &str, font: &str, embedded: &EmbeddedFontReference) -> String {
    format!(
        "{place}: the w:{} of the font {}",
        embedded.style.to_xml(),
        shorten(font)
    )
}

/// Reads the programs of the fonts the font table embeds, from the parts its
/// relationships lead to: each part once, however many fonts name it, under however many
/// keys and spellings of its name. A part the package does not have or cannot read is
/// reported once, one that is no font with a key once for that key.
///
/// Word obfuscates an embedded font (ECMA-376 Part 1, §17.8.1): its first 32 bytes are
/// XORed with the 16 bytes of the GUID of `w:fontKey`, twice over: the bytes its
/// hexadecimal digits give, read in pairs as written, in reverse order. The fonts of
/// Word's and LibreOffice's files in the corpora all turn into fonts so, and none in the
/// order of the GUID's fields. A program that starts as a font with the key is taken so;
/// one that does only without it is taken as it is; one that does neither is reported
/// and left out. Only the first four bytes are checked, so a program that starts as a
/// font may still be damaged further on. Keys that give the same program share it; one
/// past the [`MAX_PROGRAMS_OF_A_PART`] different ones a part may have is reported and
/// left out. Only a limit of the package stops the reading.
pub(super) fn read_programs(
    document: &mut Document,
    part: &Part<'_>,
    diagnostics: &mut Diagnostics,
) -> Result<()> {
    let place = part.name().as_str();
    // What is asked of each part the package has, in the order the font table names them,
    // and where each part is in it.
    let mut parts: Vec<(Part<'_>, Vec<Request<'_>>)> = Vec::new();
    let mut index: HashMap<&PartName, usize> = HashMap::new();
    let mut missing: HashSet<PartName> = HashSet::new();
    for font in &mut document.fonts {
        for embedded in &mut font.embedded {
            let what = || describe(place, &font.name, embedded);
            let Some(relationship) = part.relationships().get(&embedded.relationship_id) else {
                diagnostics.push(DiagnosticKind::UnexpectedContent, || {
                    format!(
                        "{} names the relationship {}, which the font table does not have",
                        what(),
                        shorten(&embedded.relationship_id)
                    )
                });
                continue;
            };
            // A font outside the package is never loaded; an internal target that names
            // no part is reported.
            let Some(name) = relationship.target_part() else {
                if relationship.target_mode() == officewright_opc::TargetMode::Internal {
                    diagnostics.push(DiagnosticKind::UnexpectedContent, || {
                        format!(
                            "{} is in {}, which is not a part of the package",
                            what(),
                            shorten(relationship.target())
                        )
                    });
                }
                continue;
            };
            let key = match embedded.key.as_deref().map(font_key) {
                None => None,
                Some(Some(key)) => Some(key),
                Some(None) => {
                    diagnostics.push(DiagnosticKind::InvalidValue, || {
                        format!("{} has a w:fontKey that is not a GUID", what())
                    });
                    continue;
                }
            };
            let Some(font_part) = part.package().part(&name) else {
                if !missing.contains(&name) {
                    diagnostics.push(DiagnosticKind::UnexpectedContent, || {
                        format!(
                            "{} is in {}, which the package does not have",
                            what(),
                            shorten(name.as_str())
                        )
                    });
                    // A name can be far longer than the target that gives it, so names are
                    // kept only as long as diagnostics are.
                    if !diagnostics.is_full() {
                        missing.insert(name);
                    }
                }
                continue;
            };
            let at = *index.entry(font_part.name()).or_insert(parts.len());
            if at == parts.len() {
                parts.push((font_part, Vec::new()));
            }
            if let Some((_, requests)) = parts.get_mut(at) {
                requests.push(Request {
                    font: &font.name,
                    embedded,
                    key,
                });
            }
        }
    }
    for (font_part, requests) in parts {
        read_programs_of(&font_part, requests, place, diagnostics)?;
    }
    Ok(())
}

/// Reads `part` and gives each of `requests`, those of the font table `place` that name
/// it, its program.
fn read_programs_of(
    part: &Part<'_>,
    requests: Vec<Request<'_>>,
    place: &str,
    diagnostics: &mut Diagnostics,
) -> Result<()> {
    let bytes = match part.read() {
        Ok(bytes) => bytes,
        Err(err @ officewright_opc::Error::LimitExceeded { .. }) => return Err(err.into()),
        Err(err) => {
            if let Some(Request { font, embedded, .. }) = requests.first() {
                diagnostics.push(DiagnosticKind::UnexpectedContent, || {
                    format!("{} cannot be read: {err}", describe(place, font, embedded))
                });
            }
            return Ok(());
        }
    };
    // The programs of one part differ in their obfuscated start only: the different ones,
    // and which of them each key gives.
    let start = bytes.get(..OBFUSCATED).unwrap_or(&bytes);
    let mut starts: Vec<Vec<u8>> = Vec::new();
    let mut by_key: HashMap<Option<[u8; 16]>, Option<usize>> = HashMap::new();
    let mut wanted: Vec<(&mut EmbeddedFontReference, usize)> = Vec::new();
    for Request {
        font,
        embedded,
        key,
    } in requests
    {
        let given = *by_key.entry(key).or_insert_with(|| {
            let refusal = match font_start(start, key) {
                None => "is not a TrueType or OpenType font".to_owned(),
                Some(start) => {
                    if let Some(known) = starts.iter().position(|known| *known == start) {
                        return Some(known);
                    }
                    if starts.len() < MAX_PROGRAMS_OF_A_PART {
                        starts.push(start);
                        return Some(starts.len() - 1);
                    }
                    format!(
                        "is left out: other keys already give {MAX_PROGRAMS_OF_A_PART} different \
                         fonts of {}",
                        shorten(part.name().as_str())
                    )
                }
            };
            diagnostics.push(DiagnosticKind::UnexpectedContent, || {
                format!("{} {refusal}", describe(place, font, embedded))
            });
            None
        });
        if let Some(given) = given {
            wanted.push((embedded, given));
        }
    }
    if starts.is_empty() {
        return Ok(());
    }
    // The first program takes the place of the part's bytes, and the second is a copy of
    // it, so that no more than two copies of the part are ever in memory.
    let mut program: Arc<[u8]> = bytes.into();
    let mut programs: Vec<Program> = Vec::new();
    for start in starts {
        if let Some(place) = Arc::make_mut(&mut program).get_mut(..start.len()) {
            place.copy_from_slice(&start);
        }
        programs.push(Program(Arc::clone(&program)));
    }
    for (embedded, given) in wanted {
        embedded.program = programs.get(given).cloned();
    }
    Ok(())
}

/// The 16 bytes of a `w:fontKey` (ST_Guid, `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`):
/// those its hexadecimal digits give, read in pairs as written, in reverse order.
fn font_key(value: &str) -> Option<[u8; 16]> {
    // Not trimmed: Office takes atomic values only with their whitespace already
    // normalized (MS-OI29500 2.1.1(a), #243).
    let digits = value.strip_prefix('{')?.strip_suffix('}')?;
    let groups: Vec<&str> = digits.split('-').collect();
    let lengths: Vec<usize> = groups.iter().map(|group| group.len()).collect();
    if lengths != [8, 4, 4, 4, 12] {
        return None;
    }
    let mut bytes = [0u8; 16];
    let hex: String = groups.concat();
    // Hexadecimal digits only: `from_str_radix` would take a sign too.
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (byte, pair) in bytes.iter_mut().rev().zip(hex.as_bytes().chunks(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

/// How many bytes at the start of a font part are obfuscated (ECMA-376 Part 1, §17.8.1).
const OBFUSCATED: usize = 32;

/// The first [`OBFUSCATED`] bytes of the font program a part gives that starts with
/// `start`, those bytes of the part: XORed with the key twice over, or as they are when
/// there is no key or only they start as a font. `None` when neither does.
fn font_start(start: &[u8], key: Option<[u8; 16]>) -> Option<Vec<u8>> {
    let with_key = key.map(|key| {
        start
            .iter()
            .zip(key.iter().chain(&key))
            .map(|(byte, k)| byte ^ k)
            .collect::<Vec<u8>>()
    });
    with_key
        .filter(|start| is_font(start))
        .or_else(|| is_font(start).then(|| start.to_vec()))
}

/// Whether bytes start as a font file: TrueType, OpenType with CFF outlines, an old
/// Apple TrueType, or a collection.
fn is_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_font_key_with_whitespace_around_it_as_word_does() {
        // MS-OI29500 2.1.1(a), #243.
        let key = "{01234567-89AB-CDEF-0123-456789ABCDEF}";
        assert!(font_key(key).is_some());
        for value in [format!(" {key}"), format!("{key}\n"), format!("\t{key} ")] {
            assert_eq!(font_key(&value), None, "{value:?}");
        }
    }
}
