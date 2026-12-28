//! Reads PNG files as `Image::from_bytes_with_parts` does, and writes a PDF that draws them: the
//! chunk reader, the decompression and its size checks, unfiltering, Adam7 interlacing
//! and the split into colour and alpha; and cuts two parts out of them, which the last bytes of
//! the input choose. A document that cuts the same parts as it is written, row by row or in
//! several readings where few bytes of them are held at a time, must hold the same.
//!
//! Each chunk's CRC is written anew before reading, so that a mutation of a chunk reaches
//! the code behind the CRC check; the unit tests check the CRC check itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_pdf::{
    Document, Image, ImageAllowance, ImageFile, ImagePart, PageSize, Pt, Uncut,
};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The CRC-32 of PNG chunks (PNG specification, annex D).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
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

/// `data` with the CRC of every whole chunk corrected.
fn with_crcs(data: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    let mut at = SIGNATURE.len();
    while let Some(length) = data
        .get(at..at + 4)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map(u32::from_be_bytes)
        .and_then(|length| usize::try_from(length).ok())
    {
        let end = at.saturating_add(8).saturating_add(length);
        let Some(crc) = data.get(at + 4..end).map(crc32) else {
            break;
        };
        let Some(slot) = data.get_mut(end..end + 4) else {
            break;
        };
        slot.copy_from_slice(&crc.to_be_bytes());
        at = end + 4;
    }
    data
}

/// The objects of a PDF that draws `images` and holds `held` bytes of their parts at a time,
/// but for those that say nothing: a part to be cut has a number for an alpha it may not have.
fn drawn(images: &[Image], held: usize) -> Vec<u8> {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4).expect("a page");
    for image in images {
        page.draw_image(image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
            .expect("an image drawn");
    }
    doc.set_image_allowance(ImageAllowance::default().with_held(held));
    let mut pdf = Vec::new();
    let uncut = doc.write_naming_uncut(&mut pdf).expect("a PDF");
    assert_eq!(uncut, []);
    let end = pdf.windows(7).rposition(|bytes| bytes == b"xref\n0 ");
    pdf.truncate(end.expect("a cross-reference table"));
    let mut objects = Vec::new();
    for object in pdf.split_inclusive(|&byte| byte == b'\n') {
        objects.extend_from_slice(object);
        if objects.ends_with(b" 0 obj\nnull\nendobj\n") {
            objects.truncate(objects.len() - b" 0 obj\nnull\nendobj\n".len());
            while objects.last().is_some_and(u8::is_ascii_digit) {
                objects.pop();
            }
        }
    }
    objects
}

fuzz_target!(|data: &[u8]| {
    if !data.starts_with(SIGNATURE) {
        return;
    }
    let number = |at: usize, below: u32| {
        let byte = data.get(data.len().wrapping_sub(at)).copied().unwrap_or(0);
        u32::from(byte) % below
    };
    let file = with_crcs(data);
    let mut chosen = Vec::new();
    let mut allowance = ImageAllowance::default();
    let read = Image::from_bytes_with_parts(file.as_slice(), &mut allowance, |width, height| {
        let of = ImagePart::new(0, 0, width, height);
        let (x, y) = (number(1, width), number(2, height));
        let (width, height) = (width - x, height - y);
        let (width, height) = (width - number(3, width), height - number(4, height));
        chosen = vec![
            ImagePart::new(x, y, width, height),
            ImagePart::new(0, 0, width, height),
        ];
        [&[of], chosen.as_slice()].concat()
    });
    let Ok(mut parts) = read else {
        return;
    };
    let image = parts.remove(0).expect("the whole image");
    // Writing copies what reading compressed; large images only slow the fuzzer down.
    if u64::from(image.width()) * u64::from(image.height()) > 1 << 20 {
        return;
    }
    let mut cut = Vec::new();
    for (part, chosen) in parts.into_iter().zip(&chosen) {
        let part = match part {
            Ok(part) => part,
            // Its rows are too long to cut, or the file takes long to unpack.
            Err(Uncut::Allowance) => return,
            Err(why) => panic!("a part of a PNG image is not cut: {why:?}"),
        };
        let size = (part.width(), part.height());
        assert_eq!(size, (chosen.width(), chosen.height()));
        cut.push(part);
    }
    let file = ImageFile::from_bytes(file).expect("the file reads again");
    let to_cut: Vec<Image> = chosen
        .iter()
        .map(|&part| file.part(part).expect("a part inside the image"))
        .collect();
    let at_once = drawn(&cut, usize::MAX);
    assert!(at_once == drawn(&to_cut, 1 << number(5, 20)), "{chosen:?}");
    drawn(&[image], usize::MAX);
});
