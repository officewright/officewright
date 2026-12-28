//! Fonts embedded in the package: their programs, read and deobfuscated.

use super::*;

const FONT_TABLE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable";
const FONT: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/font";

/// The key of `{00112233-4455-6677-8899-AABBCCDDEEFF}`: the bytes its hexadecimal digits
/// give, read in pairs as written, in reverse order (ECMA-376 Part 1, §17.8.1).
const KEY: &str = "{00112233-4455-6677-8899-AABBCCDDEEFF}";
const KEY_BYTES: [u8; 16] = [
    0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];

/// The start of a TrueType font (`00 01 00 00`), then `size - 4` bytes counting up.
pub(super) fn truetype(size: usize) -> Vec<u8> {
    let mut font = vec![0, 1, 0, 0];
    font.extend((0..size.saturating_sub(4)).map(|n| (n % 251) as u8));
    font
}

/// A font obfuscated with [`KEY_BYTES`]: its first 32 bytes XORed with them twice over.
fn obfuscated(font: &[u8]) -> Vec<u8> {
    let mut bytes = font.to_vec();
    for (n, byte) in bytes.iter_mut().take(32).enumerate() {
        *byte ^= KEY_BYTES[n % 16];
    }
    bytes
}

/// A package whose font table declares `fonts` (the XML of each `w:font`), with the
/// font table's relationships and the files of the font parts.
fn package_with_fonts(fonts: &str, relationships: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    package_with_body_and_fonts("<w:p/>", fonts, relationships, files)
}

/// A package of `body`, whose font table declares `fonts`, as [`package_with_fonts`].
pub(super) fn package_with_body_and_fonts(
    body: &str,
    fonts: &str,
    relationships: &str,
    files: &[(&str, &[u8])],
) -> Vec<u8> {
    let table = format!(
        r#"<w:fonts xmlns:w="{W}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{fonts}</w:fonts>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{relationships}</Relationships>"#
    );
    let mut all: Vec<(&str, &[u8])> = vec![
        ("word/fontTable.xml", table.as_bytes()),
        ("word/_rels/fontTable.xml.rels", rels.as_bytes()),
    ];
    all.extend_from_slice(files);
    files_package(
        body,
        &format!(r#"<Relationship Id="rIdFonts" Type="{FONT_TABLE}" Target="fontTable.xml"/>"#),
        &all,
        r#"<Default Extension="odttf" ContentType="application/vnd.openxmlformats-officedocument.obfuscatedFont"/>"#,
    )
}

pub(super) fn relationship(id: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{FONT}" Target="{target}"/>"#)
}

/// A `w:font` named `name` with these embedding elements.
pub(super) fn font(name: &str, embedded: &str) -> String {
    format!(r#"<w:font w:name="{name}">{embedded}</w:font>"#)
}

/// The program of each embedded font, by the font's name and the style.
fn programs(document: &Document) -> Vec<(String, EmbeddedFontStyle, Option<&[u8]>)> {
    document
        .fonts()
        .iter()
        .flat_map(|font| {
            font.embedded()
                .iter()
                .map(|embedded| (font.name().to_owned(), embedded.style(), embedded.program()))
        })
        .collect()
}

#[test]
fn reads_and_deobfuscates_embedded_fonts() {
    let alpha = truetype(100);
    let beta = [b"OTTO".as_slice(), &[7; 60]].concat();
    let gamma = truetype(80);
    let fonts = [
        // Two styles of one part with one key: read once.
        font(
            "Alpha",
            &format!(
                r#"<w:embedRegular r:id="rId1" w:fontKey="{KEY}"/><w:embedBold r:id="rId1" w:fontKey="{KEY}" w:subsetted="1"/>"#
            ),
        ),
        // No key: the part as it is.
        font("Beta", r#"<w:embedRegular r:id="rId2"/>"#),
        // A key, but the part is not obfuscated.
        font("Gamma", &format!(r#"<w:embedItalic r:id="rId3" w:fontKey="{KEY}"/>"#)),
        // A font outside the package is never loaded, and not reported.
        font("Theta", r#"<w:embedRegular r:id="rId7"/>"#),
    ]
    .concat();
    let relationships = [
        relationship("rId1", "fonts/font1.odttf"),
        relationship("rId2", "fonts/font2.ttf"),
        relationship("rId3", "fonts/font3.odttf"),
        format!(
            r#"<Relationship Id="rId7" Type="{FONT}" Target="https://example.com/font.ttf" TargetMode="External"/>"#
        ),
    ]
    .concat();
    let hidden = obfuscated(&alpha);
    assert_ne!(hidden, alpha);
    let package = package_with_fonts(
        &fonts,
        &relationships,
        &[
            ("word/fonts/font1.odttf", &hidden),
            ("word/fonts/font2.ttf", &beta),
            ("word/fonts/font3.odttf", &gamma),
        ],
    );
    let document = Document::from_bytes(package).unwrap();
    let programs = programs(&document);
    assert_eq!(
        programs,
        [
            (
                "Alpha".to_owned(),
                EmbeddedFontStyle::Regular,
                Some(&*alpha)
            ),
            ("Alpha".to_owned(), EmbeddedFontStyle::Bold, Some(&*alpha)),
            ("Beta".to_owned(), EmbeddedFontStyle::Regular, Some(&*beta)),
            ("Gamma".to_owned(), EmbeddedFontStyle::Italic, Some(&*gamma)),
            ("Theta".to_owned(), EmbeddedFontStyle::Regular, None),
        ]
    );
    // One program for both styles of Alpha.
    assert!(std::ptr::eq(programs[0].2.unwrap(), programs[1].2.unwrap()));
    assert!(
        document.diagnostics().is_empty(),
        "{:?}",
        document.diagnostics()
    );
    // The bytes stay out of debug output.
    let debug = format!("{:?}", document.fonts()[0].embedded()[0]);
    assert!(debug.contains("Program(100 bytes)"), "{debug}");
}

#[test]
fn reports_embedded_fonts_it_cannot_read() {
    let fonts = [
        // Neither with the key nor without it a font.
        font(
            "Delta",
            &format!(r#"<w:embedRegular r:id="rId4" w:fontKey="{KEY}"/>"#),
        ),
        font(
            "Epsilon",
            r#"<w:embedRegular r:id="rId4" w:fontKey="{0011-22}"/>"#,
        ),
        // Without a key, not a font either.
        font("Kappa", r#"<w:embedRegular r:id="rId4"/>"#),
        font("Zeta", r#"<w:embedRegular r:id="rId9"/>"#),
        font("Eta", r#"<w:embedBoldItalic r:id="rId6"/>"#),
        // A damaged entry of the package.
        font(
            "Iota",
            &format!(r#"<w:embedRegular r:id="rId8" w:fontKey="{KEY}"/>"#),
        ),
        // Internal targets that name no part.
        font("Lambda", r#"<w:embedRegular r:id="rId10"/>"#),
        font("Mu", r#"<w:embedBold r:id="rId11"/>"#),
        // A sign among the digits, and a GUID without its braces.
        font(
            "Nu",
            r#"<w:embedRegular r:id="rId4" w:fontKey="{+0112233-4455-6677-8899-AABBCCDDEEFF}"/>"#,
        ),
        font(
            "Xi",
            r#"<w:embedRegular r:id="rId4" w:fontKey="00112233-4455-6677-8899-AABBCCDDEEFF"/>"#,
        ),
    ]
    .concat();
    let relationships = [
        relationship("rId4", "fonts/font4.odttf"),
        relationship("rId6", "fonts/gone.odttf"),
        relationship("rId8", "fonts/font8.odttf"),
        relationship("rId10", "../../../font.odttf"),
        relationship("rId11", "#font"),
    ]
    .concat();
    let damaged = obfuscated(&truetype(64));
    let mut package = package_with_fonts(
        &fonts,
        &relationships,
        &[
            (
                "word/fonts/font4.odttf",
                b"not a font at all, with or without a key",
            ),
            ("word/fonts/font8.odttf", &damaged),
        ],
    );
    let at = package
        .windows(damaged.len())
        .position(|window| window == damaged)
        .unwrap();
    package[at + 40] ^= 0xFF;
    let document = Document::from_bytes(package).unwrap();
    assert!(
        programs(&document)
            .iter()
            .all(|(_, _, program)| program.is_none())
    );
    let messages: Vec<String> = document
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(messages.len(), 10, "{messages:?}");
    // First what is wrong with the references, then, part by part, with the parts.
    let place = "/word/fontTable.xml: ";
    assert_eq!(
        messages[..9],
        [
            format!(
                "{place}the w:embedRegular of the font Epsilon has a w:fontKey that is not a GUID"
            ),
            format!(
                "{place}the w:embedRegular of the font Zeta names the relationship rId9, which the font table does not have"
            ),
            format!(
                "{place}the w:embedBoldItalic of the font Eta is in /word/fonts/gone.odttf, which the package does not have"
            ),
            format!(
                "{place}the w:embedRegular of the font Lambda is in ../../../font.odttf, which is not a part of the package"
            ),
            format!(
                "{place}the w:embedBold of the font Mu is in #font, which is not a part of the package"
            ),
            format!("{place}the w:embedRegular of the font Nu has a w:fontKey that is not a GUID"),
            format!("{place}the w:embedRegular of the font Xi has a w:fontKey that is not a GUID"),
            format!(
                "{place}the w:embedRegular of the font Delta is not a TrueType or OpenType font"
            ),
            format!(
                "{place}the w:embedRegular of the font Kappa is not a TrueType or OpenType font"
            ),
        ]
    );
    assert!(
        messages[9].starts_with(&format!(
            "{place}the w:embedRegular of the font Iota cannot be read: "
        )),
        "{messages:?}"
    );
    // A key that is not a GUID is a value of the wrong form; the rest is content the
    // package lacks or that is not what it should be.
    let kinds: Vec<crate::DiagnosticKind> = document
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.kind())
        .collect();
    let (invalid, unexpected) = (
        crate::DiagnosticKind::InvalidValue,
        crate::DiagnosticKind::UnexpectedContent,
    );
    assert_eq!(
        kinds,
        [
            invalid, unexpected, unexpected, unexpected, unexpected, invalid, invalid, unexpected,
            unexpected, unexpected,
        ]
    );
}

/// The `w:fontKey` whose key is `bytes`: the GUID whose hexadecimal digits, read in pairs
/// as written, give them in reverse order.
fn guid(bytes: [u8; 16]) -> String {
    let hex: String = bytes.iter().rev().map(|b| format!("{b:02X}")).collect();
    format!(
        "{{{}-{}-{}-{}-{}}}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

#[test]
fn takes_each_kind_of_font_and_prefers_the_program_the_key_gives() {
    // A part that starts as OpenType (OTTO) as it is and as an old Apple TrueType font
    // (true) with the key: the key was given, so its program is the one taken.
    let mut key = [0x5A; 16];
    for (k, (a, b)) in key.iter_mut().zip(b"OTTO".iter().zip(b"true")) {
        *k = a ^ b;
    }
    let mut both = b"OTTO".to_vec();
    both.extend((0..60).map(|n| n as u8));
    let mut collection = b"ttcf".to_vec();
    collection.extend((0..60).map(|n| n as u8));
    let fonts = [
        font(
            "Omicron",
            &format!(r#"<w:embedRegular r:id="rId1" w:fontKey="{}"/>"#, guid(key)),
        ),
        font("Pi", r#"<w:embedRegular r:id="rId2"/>"#),
    ]
    .concat();
    let relationships = [
        relationship("rId1", "fonts/both.odttf"),
        relationship("rId2", "fonts/collection.odttf"),
    ]
    .concat();
    let document = Document::from_bytes(package_with_fonts(
        &fonts,
        &relationships,
        &[
            ("word/fonts/both.odttf", &both),
            ("word/fonts/collection.odttf", &collection),
        ],
    ))
    .unwrap();
    assert!(
        document.diagnostics().is_empty(),
        "{:?}",
        document.diagnostics()
    );
    let starts: Vec<Option<&[u8]>> = programs(&document)
        .iter()
        .map(|(_, _, program)| program.and_then(|program| program.get(..4)))
        .collect();
    assert_eq!(starts, [Some(&b"true"[..]), Some(&b"ttcf"[..])]);
    // Past the 32 bytes the key covers, the program is the part's.
    let taken = programs(&document)[0].2.unwrap();
    assert_eq!(taken.get(32..), both.get(32..));
}

#[test]
fn stops_at_a_limit_of_the_package_while_reading_embedded_fonts() {
    // Below the least total size of the parts read that opens the document, the limit
    // stops the reading rather than being reported as a font that cannot be read.
    let fonts = font(
        "Alpha",
        &format!(r#"<w:embedRegular r:id="rId1" w:fontKey="{KEY}"/>"#),
    );
    let program = truetype(20_000);
    let hidden = obfuscated(&program);
    let package = package_with_fonts(
        &fonts,
        &relationship("rId1", "fonts/font1.odttf"),
        &[("word/fonts/font1.odttf", &hidden)],
    );
    let opened = |total| {
        LoadOptions::new()
            .with_limits(Limits::new().with_max_total_size(total))
            .open_bytes(package.clone())
    };
    let (mut low, mut high) = (0, 1 << 20);
    while low + 1 < high {
        let middle = (low + high) / 2;
        if opened(middle).is_ok() {
            high = middle;
        } else {
            low = middle;
        }
    }
    let err = opened(high - 1).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded { .. }), "{err}");
    let document = opened(high).unwrap();
    assert_eq!(document.fonts()[0].embedded()[0].program(), Some(&*program));
}

/// A regular font named `name` that names the part of relationship `id` with `key`.
fn keyed(name: &str, id: &str, key: [u8; 16]) -> String {
    font(
        name,
        &format!(r#"<w:embedRegular r:id="{id}" w:fontKey="{}"/>"#, guid(key)),
    )
}

/// [`KEY_BYTES`] with the byte at `byte` changed by `n`: at 0 the key gives no font, at 15
/// it still gives a font's first four bytes.
fn wrong_key(byte: usize, n: u8) -> [u8; 16] {
    let mut key = KEY_BYTES;
    key[byte] ^= n;
    key
}

#[test]
fn reads_a_font_part_once_however_many_keys_and_spellings_name_it() {
    let program = truetype(20_000);
    let hidden = obfuscated(&program);
    // Two fonts with the right key, through relationships that spell the name otherwise,
    // among twenty with wrong ones.
    let mut fonts: Vec<String> = (1..=20)
        .map(|n| keyed(&format!("Wrong {n}"), "rId1", wrong_key(0, n)))
        .collect();
    fonts.insert(7, keyed("Right 1", "rId1", KEY_BYTES));
    fonts.push(keyed("Right 2", "rId2", KEY_BYTES));
    let package = package_with_fonts(
        &fonts.concat(),
        &[
            relationship("rId1", "fonts/font1.odttf"),
            relationship("rId2", "Fonts/F%6Fnt1.ODTTF"),
        ]
        .concat(),
        &[("word/fonts/font1.odttf", &hidden)],
    );
    // Room for every part to be read once and no more: a second reading of the font goes
    // past it.
    let total = size_of_entries(&package);
    let document = open_within(&package, total).unwrap();
    let read: Vec<(String, &[u8])> = programs(&document)
        .into_iter()
        .filter_map(|(name, _, program)| Some((name, program?)))
        .collect();
    assert_eq!(
        read,
        [
            ("Right 1".to_owned(), &*program),
            ("Right 2".to_owned(), &*program)
        ]
    );
    assert!(std::ptr::eq(read[0].1, read[1].1));
    // Each wrong key is reported.
    let messages = messages(&document);
    assert_eq!(messages.len(), 20, "{messages:?}");
    assert!(
        messages
            .iter()
            .all(|message| message.ends_with(" is not a TrueType or OpenType font")),
        "{messages:?}"
    );
    // The limit still stops the reading.
    let err = open_within(&package, total - 1).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded { .. }), "{err}");
}

#[test]
fn keeps_two_programs_of_a_font_part_at_most() {
    // Every key gives the first four bytes of a font, so that nothing tells the right one:
    // the first two are kept, the right one after a wrong one among them, and the others
    // left out, each reported once.
    let program = truetype(100);
    let hidden = obfuscated(&program);
    let fonts = [
        keyed("Alpha", "rId1", wrong_key(15, 1)),
        keyed("Beta", "rId1", KEY_BYTES),
        keyed("Gamma", "rId1", wrong_key(15, 2)),
        keyed("Delta", "rId1", wrong_key(15, 2)),
        keyed("Epsilon", "rId1", wrong_key(15, 1)),
        keyed("Zeta", "rId1", wrong_key(15, 3)),
        // Another part has two of its own.
        keyed("Eta", "rId2", wrong_key(15, 2)),
    ]
    .concat();
    let document = Document::from_bytes(package_with_fonts(
        &fonts,
        &[
            relationship("rId1", "fonts/font1.odttf"),
            relationship("rId2", "fonts/font2.odttf"),
        ]
        .concat(),
        &[
            ("word/fonts/font1.odttf", &hidden),
            ("word/fonts/font2.odttf", &hidden),
        ],
    ))
    .unwrap();
    // The key covers the first 32 bytes twice over, so a wrong last byte shows twice.
    let given = |n: u8| {
        let mut given = program.clone();
        given[15] ^= n;
        given[31] ^= n;
        given
    };
    let (first, third) = (given(1), given(2));
    let programs = programs(&document);
    let read: Vec<(&str, Option<&[u8]>)> = programs
        .iter()
        .map(|(name, _, program)| (&**name, *program))
        .collect();
    assert_eq!(
        read,
        [
            ("Alpha", Some(&*first)),
            ("Beta", Some(&*program)),
            ("Gamma", None),
            ("Delta", None),
            ("Epsilon", Some(&*first)),
            ("Zeta", None),
            ("Eta", Some(&*third)),
        ]
    );
    assert!(std::ptr::eq(read[0].1.unwrap(), read[4].1.unwrap()));
    let left_out = |name: &str| {
        format!(
            "/word/fontTable.xml: the w:embedRegular of the font {name} is left out: other keys already give 2 different fonts of /word/fonts/font1.odttf"
        )
    };
    assert_eq!(messages(&document), [left_out("Gamma"), left_out("Zeta")]);
}

#[test]
fn shares_one_program_among_the_keys_of_a_font_that_is_not_obfuscated() {
    // More keys than programs are kept of a part, and none at all; a font shorter than the
    // bytes a key covers, too.
    for size in [100, 10] {
        let program = truetype(size);
        let mut fonts: Vec<String> = (1..=5)
            .map(|n| keyed(&format!("Key {n}"), "rId1", wrong_key(0, n)))
            .collect();
        fonts.push(font("No key", r#"<w:embedRegular r:id="rId1"/>"#));
        let document = Document::from_bytes(package_with_fonts(
            &fonts.concat(),
            &relationship("rId1", "fonts/font1.ttf"),
            &[("word/fonts/font1.ttf", &program)],
        ))
        .unwrap();
        assert!(messages(&document).is_empty(), "{:?}", messages(&document));
        let shared: Vec<&std::sync::Arc<[u8]>> = document
            .fonts()
            .iter()
            .map(|font| &font.embedded()[0].program.as_ref().unwrap().0)
            .collect();
        assert_eq!(shared.len(), 6);
        assert_eq!(&**shared[0], &*program);
        assert!(
            shared
                .iter()
                .all(|program| std::sync::Arc::ptr_eq(program, shared[0]))
        );
    }
}

#[test]
fn deobfuscates_a_font_shorter_than_the_bytes_a_key_covers() {
    let program = truetype(10);
    let document = Document::from_bytes(package_with_fonts(
        &keyed("Alpha", "rId1", KEY_BYTES),
        &relationship("rId1", "fonts/font1.odttf"),
        &[("word/fonts/font1.odttf", &obfuscated(&program))],
    ))
    .unwrap();
    assert_eq!(programs(&document)[0].2, Some(&*program));
}

#[test]
fn reports_a_font_part_it_does_not_have_or_cannot_read_once() {
    let hidden = obfuscated(&truetype(64));
    let fonts = [
        keyed("Gone 1", "rId1", KEY_BYTES),
        keyed("Gone 2", "rId1", wrong_key(0, 1)),
        keyed("Gone 3", "rId2", KEY_BYTES),
        keyed("Damaged 1", "rId3", KEY_BYTES),
        keyed("Damaged 2", "rId3", wrong_key(0, 1)),
        keyed("Damaged 3", "rId4", KEY_BYTES),
    ]
    .concat();
    let mut package = package_with_fonts(
        &fonts,
        &[
            relationship("rId1", "fonts/gone.odttf"),
            relationship("rId2", "Fonts/g%6Fne.odttf"),
            relationship("rId3", "fonts/font1.odttf"),
            relationship("rId4", "fonts/FONT1.odttf"),
        ]
        .concat(),
        &[("word/fonts/font1.odttf", &hidden)],
    );
    let at = package
        .windows(hidden.len())
        .position(|window| window == hidden)
        .unwrap();
    package[at + 40] ^= 0xFF;
    let document = Document::from_bytes(package).unwrap();
    assert!(
        programs(&document)
            .iter()
            .all(|(_, _, program)| program.is_none())
    );
    let messages = messages(&document);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(
        messages[0],
        "/word/fontTable.xml: the w:embedRegular of the font Gone 1 is in /word/fonts/gone.odttf, which the package does not have"
    );
    assert!(
        messages[1].starts_with(
            "/word/fontTable.xml: the w:embedRegular of the font Damaged 1 cannot be read: "
        ),
        "{messages:?}"
    );
}
